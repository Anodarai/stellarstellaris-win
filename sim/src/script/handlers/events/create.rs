//! The effects of the area that make, finish or remove objects (`events_create.lua`,
//! docs/script_events.md): missions and contracts, special projects, patrons' first contacts, arc
//! sites, cosmic storms and their influence fields, astral rifts, the grand archive, random
//! anomalies, and the bypass and pop faction events.
//!
//! [V] read in the Linux 4.5.2 binary, [I] inferred (the docs, the save's fields, the game's own
//! console runs of the same effects: docs/script_events.md "The coverage save").

use mlua::{Function, Table, Value};

use super::{etext, is_text, param, param_text, unq, unq_eq, Ex, NO_ID};
use crate::engine::script::lw::{En, V};
use crate::script::core::{err, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;
use crate::world::lua_tostring;

pub fn register(b: &mut Builder) {
    b.effect("enable_mission", enable_mission);
    b.effect("stop_mission", stop_mission);
    b.effect("add_mission_counter", add_mission_counter);
    b.effect("set_mission_counter", set_mission_counter);
    b.effect("cancel_contract", cancel_contract);
    b.effect("complete_special_project", complete_special_project);
    b.effect("fleet_action_research_special_project", fleet_action_research_special_project);
    b.effect("create_patron_relation", create_patron_relation);
    b.effect("set_patron_first_contact_state", set_patron_first_contact_state);
    b.effect("enable_patron_first_contact_project", enable_patron_first_contact_project);
    b.effect("set_awareness", set_awareness);
    b.effect("add_awareness", add_awareness);
    b.effect("give_culling_rewards", give_culling_rewards);
    b.effect("create_archaeological_site", create_archaeological_site);
    b.effect("finish_current_stage", finish_current_stage);
    b.effect("finish_site", finish_site);
    b.effect("create_cosmic_storm", create_cosmic_storm);
    b.effect("create_cosmic_storm_influence_field", create_cosmic_storm_influence_field);
    b.effect("destroy_cosmic_storm_influence_field", destroy_cosmic_storm_influence_field);
    b.effect("recalculate_storm_influence_field", recalculate_storm_influence_field);
    b.effect("spawn_astral_rift", spawn_astral_rift);
    b.effect("finish_astral_rift", finish_astral_rift);
    b.effect("set_next_astral_rift_event", set_next_astral_rift_event);
    b.effect("fill_astral_rift_event_pool", fill_astral_rift_event_pool);
    b.effect("perform_astral_action_unlock_check", perform_astral_action_unlock_check);
    b.effect("unlock_exhibit", unlock_exhibit);
    b.effect("give_specimen", give_specimen);
    b.effect("remove_specimen", remove_specimen);
    b.effect("steal_specimens", steal_specimens);
    b.effect("spawn_random_anomaly", spawn_random_anomaly);
    b.effect("bypass_event", bypass_event);
    b.effect("pop_faction_event", pop_faction_event);
}

/// The id a scope has as the Lua passes it on (NaN: none, which no object has)
fn nid(x: &Ex, sc: &Scope) -> f64 {
    x.id(sc).unwrap_or(f64::NAN)
}

/// A definition block's stage, as `type(x.value) == "table"` takes it: a block, or (a token) a
/// table that is no block of the definition's (read as empty)
fn stage_of(x: &Ex, en: &En) -> R<Option<V>> {
    if !en.key_is("stage") {
        return Ok(None);
    }
    if en.value.is_block() {
        return Ok(Some(en.value.clone()));
    }
    if en.text.is_some() {
        return Ok(Some(x.new_block()?));
    }
    Ok(None)
}

impl<'a> Ex<'a> {
    /// `ctx_of(b, file)`: a context from a saved scope block (engine.script.event_save's
    /// parse_scope)
    fn ctx_of(&self, b: &V, file: Value) -> R<Option<Ctx>> {
        if !b.is_block() {
            return Ok(None);
        }
        let f: Function = self.module("engine.script.event_save")?.get("parse_scope")?;
        let Value::Table(p) = f.call::<Value>(self.c.lv(b)?)? else { return Ok(None) };
        let this: Value = p.get("this")?;
        let from = match p.get::<Value>("from_rec")? {
            Value::Table(r) => r.get::<Value>("this")?,
            _ => Value::Nil,
        };
        let targets: Value = p.get("targets")?;
        let nc: Function = self.sx.m.get("new_ctx")?;
        let t: Table = nc.call((this, from, targets, file))?;
        Ok(Some(Ctx::from_lua(t)))
    }

    /// `event_save.ctx_block(ctx)`
    fn ctx_block(&self, ctx: &Ctx) -> R<V> {
        let f: Function = self.module("engine.script.event_save")?.get("ctx_block")?;
        Ok(self.c.v(f.call::<Value>(self.sx.twin(ctx)?)?))
    }

    /// `run(block, ctx)`: an effect block run with a context
    fn run(&self, block: &V, ctx: Option<&Ctx>) -> R<()> {
        match ctx {
            Some(ctx) if block.is_block() => self.effect(block, ctx),
            _ => Ok(()),
        }
    }

    /// `system_of(sc)`: a scope's system (a system, or a planet's, ship's, fleet's, starbase's)
    pub(super) fn system_of(&self, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(sc) = sc else { return Ok(None) };
        if sc.is_none() {
            return Ok(None);
        }
        if self.kind_is(sc, "system") {
            return Ok(self.id(sc));
        }
        let kind = self.kind(sc);
        let o = self.object_of(&kind, self.id(sc))?;
        if !o.truthy() {
            return Ok(None);
        }
        match &*kind {
            "planet" => self.origin_of(&o, "coordinate"),
            "fleet" => match self.origin_of(&o, "movement_manager")? {
                Some(s) => Ok(Some(s)),
                None => Ok(self.c.path(&o, &["movement_manager", "coordinate", "origin"])?.num()),
            },
            "ship" => match self.fref(&o, "fleet")? {
                Some(f) => self.system_of(Some(&self.scope("fleet", f)?)),
                None => Ok(None),
            },
            "starbase" => match self.fref(&o, "station")? {
                Some(st) => self.system_of(Some(&self.scope("ship", st)?)),
                None => Ok(None),
            },
            _ => self.origin_of(&o, "coordinate"),
        }
    }

    // --- missions -----------------------------------------------------------------------------

    fn mission_def(&self, key: &V) -> R<Option<Table>> {
        self.def_v("common/missions/missions", key)
    }

    fn country_missions(&self, c: &V) -> R<Vec<f64>> {
        let evb = self.events_block(c, false)?;
        if !evb.truthy() {
            return Ok(Vec::new());
        }
        self.id_list(&evb, "missions")
    }

    /// `find_mission(cid, key)`: the country's mission of that type
    fn find_mission(&self, cid: f64, key: &V) -> R<Option<(f64, V)>> {
        let c = self.object("country", cid)?;
        if !c.truthy() {
            return Ok(None);
        }
        for id in self.country_missions(&c)? {
            let m = self.object("mission", id)?;
            if m.truthy() && unq_eq(&self.field(&m, "mission")?, key) {
                return Ok(Some((id, m)));
            }
        }
        Ok(None)
    }

    /// `mission_effect(id, m, name)`: the mission's own effects (`on_start`, `on_success` ...):
    /// this = the operator, prev = the issuer, from = the mission's scope
    /// (99_README_MISSIONS.txt)
    fn mission_effect(&self, m: &V, name: &str) -> R<()> {
        let Some(d) = self.mission_def(&self.funq(m, "mission")?)? else { return Ok(()) };
        let block = self.dfield(&self.dblock(&d)?, name)?;
        if !block.is_block() {
            return Ok(());
        }
        let op = self.fref(m, "operator")?;
        let this = match op {
            Some(o) => Some(self.scope("country", o)?),
            None => Some(Scope::NONE),
        };
        let ctx = self.new_ctx(this.as_ref(), None, Value::Nil, Ex::dfile(&d)?)?;
        let t = self.sx.twin(&ctx)?;
        if let Some(sctx) = self.ctx_of(&self.field(m, "scope")?, Value::Nil)? {
            t.raw_set("from", self.sx.field(&sctx, F::This)?)?;
        }
        if let Some(iss) = self.fref(m, "issuer")? {
            t.raw_set("prev", self.scope_lv(Some(&self.scope("country", iss)?)))?;
        }
        self.run(&block, Some(&ctx))
    }

    /// `end_mission(id, m, status)`: its status, its effects (on_success, or on_cancel; then
    /// on_stop), taken out of its country's list and of the store (NMissionUtil::StopMission [V];
    /// the order of the effects from the README [I])
    fn end_mission(&self, id: f64, m: &V, status: &str) -> R<()> {
        self.set_str(m, "status", status)?;
        self.mission_effect(m, if status == "success" { "on_success" } else { "on_cancel" })?;
        self.mission_effect(m, "on_stop")?;
        let op = self.fref(m, "operator")?;
        let c = self.object_of("country", op)?;
        let evb = if c.truthy() { self.events_block(&c, false)? } else { V::Nil };
        let l = if evb.truthy() { self.field(&evb, "missions")? } else { V::Nil };
        if l.is_block() {
            self.c.remove_value(&l, &V::Num(id))?;
        }
        self.remove("mission", id)
    }

    /// `counter_max(m, counter)`: the type's max of a counter
    fn counter_max(&self, m: &V, counter: &str) -> R<Option<f64>> {
        let Some(d) = self.mission_def(&self.funq(m, "mission")?)? else { return Ok(None) };
        let cb = self.dfield(&self.dblock(&d)?, "counter")?;
        if !cb.is_block() {
            return Ok(None);
        }
        let x = self.dfield(&cb, counter)?;
        if !x.is_block() {
            return Ok(None);
        }
        Ok(self.dfield(&x, "max")?.num())
    }

    /// `set_counter(id, m, counter, v)`: a mission's counter (`counter = { <key> = n }` in the
    /// mission [I: CObjectiveCounterTracker's label not read]), clamped to [0, the type's max]; a
    /// mission whose counters all reach their max has succeeded [I]
    fn set_counter(&self, id: f64, m: &V, counter: &str, v: f64) -> R<()> {
        let max = self.counter_max(m, counter)?;
        let mut v = v;
        if v < 0.0 {
            v = 0.0;
        }
        if let Some(mx) = max {
            if v > mx {
                v = mx;
            }
        }
        let cb = self.child_block(m, "counter")?;
        self.set_num(&cb, counter, v)?;
        // all reached: success
        let Some(d) = self.mission_def(&self.funq(m, "mission")?)? else { return Ok(()) };
        let defined = self.dfield(&self.dblock(&d)?, "counter")?;
        if !defined.is_block() {
            return Ok(());
        }
        for x in self.c.entries(&defined)? {
            if let Some(k) = &x.key {
                if x.value.is_block() {
                    if let Some(mx) = self.dfield(&x.value, "max")?.num() {
                        if self.fnum(&cb, k)?.unwrap_or(0.0) < mx {
                            return Ok(());
                        }
                    }
                }
            }
        }
        self.end_mission(id, m, "success")
    }

    /// `counter_target(e, ctx)`: the mission in scope, or the country's of the named type
    fn counter_target(&self, e: &Stmt, ctx: &Ctx) -> R<Option<(f64, V)>> {
        let this = self.this_some(ctx)?;
        if self.kind_is(&this, "mission") {
            let id = nid(self, &this);
            return Ok(Some((id, self.object("mission", id)?)));
        }
        let Some(cid) = self.this_country_id(ctx)? else { return Ok(None) };
        let key = param_text(e, "mission").map(|s| V::s(&s)).unwrap_or(V::Nil);
        self.find_mission(cid, &key)
    }

    // --- patrons ------------------------------------------------------------------------------

    /// `patron_relation(cid, patron, create)`: the country's relation with a patron: the save's
    /// patron_relations = { id = { owner patron position contact special_project ...
    /// patron_relation_start_date } } (CPatronRelation::WriteMembers [V]), its id in the country's
    /// modules = { standard_shroud_module = { patron_relations = { ids } } }
    /// (CShroudCountryModule::WriteMembers [V]); the store and fields handlers/general_systems.lua's
    /// patron effects use
    fn patron_relation(&self, cid: f64, patron: &str, create: bool) -> R<V> {
        let want = V::s(patron);
        for rid in self.all("patron_relations")? {
            let r = self.object("patron_relations", rid)?;
            if r.truthy() && self.fnum(&r, "owner")? == Some(cid) && unq_eq(&self.field(&r, "patron")?, &want) {
                return Ok(r);
            }
        }
        if !create {
            return Ok(V::Nil);
        }
        let c = self.object("country", cid)?;
        if !c.truthy() || self.def("common/patrons", patron)?.is_none() {
            return Ok(V::Nil);
        }
        // CShroudCountryModule::CreatePatronRelation [V call]: owner, patron, its type's position,
        // contact none, the start date [I: the fields' values]
        let b = self.new_block()?;
        self.append_num(&b, "owner", cid)?;
        self.append_quoted(&b, "patron", patron)?;
        if let Some(d) = self.def("common/patrons", patron)? {
            let pos = self.dfield(&self.dblock(&d)?, "position")?;
            if pos.is_block() {
                let p = self.new_block()?;
                self.append_num(&p, "x", self.dfield(&pos, "x")?.num().unwrap_or(0.0))?;
                self.append_num(&p, "y", self.dfield(&pos, "y")?.num().unwrap_or(0.0))?;
                self.append(&b, "position", p)?;
            }
        }
        self.append_str(&b, "contact", "none")?;
        self.append_quoted(&b, "patron_relation_start_date", &Ex::date_text(self.today()?))?;
        self.c.wcall("ensure_store", "patron_relations")?;
        let rid = self.next_index("patron_relations")?;
        self.create("patron_relations", rid, &b)?;
        let m = self.module_of(&c, "standard_shroud_module", true)?;
        let l = self.child_block(&m, "patron_relations")?;
        self.append_value(&l, &V::Num(rid), false)?;
        Ok(b)
    }

    // --- awareness ----------------------------------------------------------------------------

    fn awareness_stage(&self, a: f64) -> R<u8> {
        Ok(if a < self.define("AWARENESS_UNAWARE_LIMIT", 1.0)? {
            1
        } else if a < self.define("AWARENESS_LOW_LIMIT", 30.0)? {
            2
        } else if a < self.define("AWARENESS_PARTIAL_LIMIT", 60.0)? {
            3
        } else if a < self.define("AWARENESS_HIGH_LIMIT", 100.0)? {
            4
        } else {
            5
        })
    }

    fn set_awareness(&self, cid: f64, c: &V, v: f64) -> R<()> {
        let old = self.fnum(c, "awareness")?.unwrap_or(0.0);
        let mn = self.define("AWARENESS_MIN", 0.0)?;
        let mx = self.define("AWARENESS_MAX", 100.0)?;
        // (math.max(min, math.min(max, v)))
        let v = if v < mx { v } else { mx };
        let v = if mn > v { mn } else { v };
        self.set_num(c, "awareness", v)?;
        let (a, b) = (self.awareness_stage(old)?, self.awareness_stage(v)?);
        if b > a {
            self.on_action("on_awareness_level_increase", &self.scope("country", cid)?, None)?;
        } else if b < a {
            self.on_action("on_awareness_level_decrease", &self.scope("country", cid)?, None)?;
        }
        Ok(())
    }

    /// `pre_ftl(ctx)`: a pre-FTL country in scope
    fn pre_ftl(&self, ctx: &Ctx) -> R<Option<(f64, V)>> {
        let Some((cid, c)) = self.this_country(ctx)? else { return Ok(None) };
        if !self.funq(&c, "type")?.eq_str("primitive") {
            return Ok(None);
        }
        Ok(Some((cid, c)))
    }

    // --- archaeological sites -----------------------------------------------------------------

    fn site_type(&self, key: &V) -> R<Option<Table>> {
        self.def_v("common/archaeological_site_types", key)
    }

    fn stages_of(&self, d: &Table) -> R<Vec<V>> {
        let mut out = Vec::new();
        for en in self.c.entries(&self.dblock(d)?)? {
            if let Some(st) = stage_of(self, &en)? {
                out.push(st);
            }
        }
        Ok(out)
    }

    /// `stage_difficulty(st)`: its number, or a draw in its `{ min max }`, else 0
    fn stage_difficulty(&self, st: &V) -> R<f64> {
        Ok(self.stage_difficulty_of(st)?.unwrap_or(0.0))
    }

    /// `M.create_site(sc, key, ctx)`: create_archaeological_site = <type>/random
    /// (CCreateArchaeologicalSiteEffect: CGameState::CreateNewArchaeologicalSite /
    /// CreateNewRandomArchaeologicalSite at the scope's spatial object [V]): a site at the object
    /// (location = { type id }), its first stage's difficulty, the stage's days
    /// (FIRST_CONTACT_DISCOVERY_DAYS's arc site define ARCHAEOLOGY_DISCOVERY_DAYS [I]); random: a
    /// type with weight whose allow / potential holds there, by weight [I]
    fn create_site(&self, sc: Option<&Scope>, key: &str) -> R<Option<f64>> {
        let Some(sc) = sc else { return Ok(None) };
        let kind = self.kind(sc);
        let lt = match &*kind {
            "system" => 0.0,
            "ship" => 1.0,
            "planet" => 2.0,
            "megastructure" => 3.0,
            "ambient_object" => 4.0,
            "starbase" => 5.0,
            _ => return Ok(None),
        };
        if !self.object_of(&kind, self.id(sc))?.truthy() {
            return Ok(None);
        }
        let mut key = key.to_string();
        if key == "random" {
            let mut cands: Vec<(String, f64)> = Vec::new();
            let mut total = 0.0;
            for k in self.keys("common/archaeological_site_types")? {
                let d = self.site_type(&V::s(&k))?;
                let (w, pot) = match &d {
                    Some(d) => {
                        let b = self.dblock(d)?;
                        (self.dfield(&b, "weight")?.num().unwrap_or(0.0), self.dfield(&b, "potential")?)
                    }
                    None => (0.0, V::Nil),
                };
                if w > 0.0 && (!pot.is_block() || self.trigger(&pot, &self.ctx_of_scope(sc)?)?) {
                    cands.push((k, w));
                    total += w;
                }
            }
            if total <= 0.0 {
                return Ok(None);
            }
            let Some(p) = self.pick(total * 1000.0)? else { return err("attempt to perform arithmetic on a nil value") };
            let mut r = (p - 1.0) / 1000.0;
            for (k, w) in &cands {
                r -= w;
                if r < 0.0 {
                    key = k.clone();
                    break;
                }
            }
            if key == "random" {
                key = cands.last().expect("a candidate").0.clone();
            }
        }
        let Some(d) = self.site_type(&V::s(&key))? else { return Ok(None) };
        let st = self.stages_of(&d)?.into_iter().next();
        self.holder("archaeological_site")?;
        let b = self.new_block()?;
        let loc = self.new_block()?;
        self.append_num(&loc, "type", lt)?;
        self.append(&loc, "id", self.id_v(sc)?)?;
        self.append(&b, "location", loc)?;
        self.append_num(&b, "last_excavator_country", NO_ID)?;
        self.append_num(&b, "excavator_fleet", NO_ID)?;
        self.append_quoted(&b, "type", &key)?;
        self.append_num(&b, "index", 0.0)?;
        self.append_num(&b, "clues", 0.0)?;
        self.append_num(&b, "last_roll", 0.0)?;
        let days = self.define("ARCHAEOLOGY_DISCOVERY_DAYS", 90.0)?;
        self.append_num(&b, "days_left", days)?;
        let diff = match &st {
            Some(st) => self.stage_difficulty(st)?,
            None => 0.0,
        };
        self.append_num(&b, "difficulty", diff)?;
        let id = self.next_id("archaeological_site")?;
        self.create("archaeological_site", id, &b)?;
        Ok(Some(id))
    }

    /// `excavator_country(s)`: the controller of its fleet, else its last excavator
    fn excavator_country(&self, s: &V) -> R<Option<f64>> {
        let f = self.fref(s, "excavator_fleet")?;
        let fb = self.object_of("fleet", f)?;
        if fb.truthy() {
            if let Some(o) = self.fref(&fb, "owner")? {
                return Ok(Some(o));
            }
        }
        self.fref(s, "last_excavator_country")
    }

    /// `finish_stage(sid, s, fire, cid)`: the stage completed (`completed = { index }`), the index
    /// advanced, its clues and roll reset; fire: the stage's event fired for the country (this =
    /// the site, from = the country [I])
    fn finish_stage(&self, sid: f64, s: &V, fire: bool, cid: Option<f64>) -> R<bool> {
        let Some(d) = self.site_type(&self.funq(s, "type")?)? else { return Ok(false) };
        let stages = self.stages_of(&d)?;
        let i = self.fnum(s, "index")?.unwrap_or(0.0);
        if i >= stages.len() as f64 {
            return Ok(false);
        }
        let comp = self.child_block(s, "completed")?;
        self.append_value(&comp, &V::Num(i), false)?;
        // (stages[i + 1], stages[i + 2]: an index that is not a whole number finds nothing)
        let at = |k: f64| -> Option<&V> {
            if k >= 1.0 && k.fract() == 0.0 {
                stages.get(k as usize - 1)
            } else {
                None
            }
        };
        let st = at(i + 1.0).cloned();
        self.set_num(s, "index", i + 1.0)?;
        self.set_num(s, "clues", 0.0)?;
        self.set_num(s, "last_roll", 0.0)?;
        if let Some(next) = at(i + 2.0).cloned() {
            let diff = self.stage_difficulty(&next)?;
            self.set_num(s, "difficulty", diff)?;
        }
        if let (true, Some(cid)) = (fire, cid) {
            let ev = match &st {
                Some(st) => self.dfield(st, "event")?.unq(),
                None => V::Nil,
            };
            if ev.truthy() {
                if let Some(events) = self.try_module("simscript.events") {
                    if let Value::Function(f) = events.get::<Value>("fire")? {
                        let country = self.scope("country", cid)?;
                        let ctx = self.sx.twin(&self.ctx_of_scope(&country)?)?;
                        let _ = f.call::<Value>((self.c.lv(&ev)?, self.scope_lv(Some(&self.scope("archaeological_site", sid)?)), ctx, self.scope_lv(Some(&country))));
                    }
                }
            }
        }
        Ok(true)
    }

    /// `finish_args(e, ctx, s)`: yes fires the stage's event for the excavator, a country gives
    /// the country without firing
    fn finish_args(&self, e: &Stmt, ctx: &Ctx, s: &V) -> R<(bool, Option<f64>)> {
        match e.value.text() {
            Some("no") => Ok((false, None)),
            Some("yes") => Ok((true, self.excavator_country(s)?)),
            t => {
                let c = self.target(t, ctx, e)?;
                Ok((false, c.filter(|c| self.kind_is(c, "country")).and_then(|c| self.id(&c))))
            }
        }
    }

    // --- cosmic storms ------------------------------------------------------------------------

    /// the systems within a radius of a point
    fn systems_near(&self, x: f64, y: f64, r: f64) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for id in self.all("system")? {
            if let Some((sx, sy)) = self.system_xy(id)? {
                if (sx - x).powi(2) + (sy - y).powi(2) <= r * r {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// `world.set(world.tree, key, id); world.meta[key] = tostring(id)`
    fn set_last_created(&self, key: &str, id: f64) -> R<()> {
        let tree = self.c.wget("tree")?;
        self.set_num(&tree, key, id)?;
        let meta: Table = self.c.w.get("meta")?;
        meta.set(key, lua_tostring(id))
    }

    // --- the grand archive --------------------------------------------------------------------

    /// `new_exhibit(c, category)`: an exhibit made for a category, its id added to the country's
    /// archive (CGrandArchiveCountryModule::UnlockExhibit [V]; the fields [I])
    fn new_exhibit(&self, c: &V, category: &str) -> R<()> {
        self.holder("exhibit")?;
        let b = self.new_block()?;
        self.append_str(&b, "exhibit_state", "unlocked")?;
        self.append_str(&b, "activated", "no")?;
        self.append_quoted(&b, "type", category)?;
        let id = self.next_id("exhibit")?;
        self.create("exhibit", id, &b)?;
        let ga = self.archive(c, true)?;
        let l = self.child_block(&ga, "exhibits")?;
        self.append_value(&l, &V::Num(id), false)
    }

    fn specimen_types(&self) -> R<Vec<String>> {
        let mut out = Vec::new();
        let Some(g) = self.def("common/defines", "NGameplay")? else { return Ok(out) };
        let t = self.dfield(&self.dblock(&g)?, "SPECIMEN_TYPES")?;
        if t.is_block() {
            for x in self.c.entries(&t)? {
                if x.key.is_none() {
                    if let Some(s) = x.text.as_deref() {
                        out.push(unq(s).to_string());
                    }
                }
            }
        }
        Ok(out)
    }

    /// `collect(cid, c, key, from_trade)`: a specimen put in a free exhibit of its category; the
    /// archive's last_acquired_exhibit; on_specimen_acquired (CGrandArchiveCountryModule::
    /// AddCollectedSpecimen [V])
    fn collect(&self, cid: f64, c: &V, key: &V, from_trade: bool) -> R<bool> {
        if self.has_specimen(c, key)?.is_some() {
            return Ok(false);
        }
        let Some((_, x)) = self.free_exhibit(c, &self.specimen_type(key)?)? else { return Ok(false) };
        self.c.set_q(&x, "specimen", key, true)?;
        self.set_str(&x, "exhibit_state", "filled")?;
        let ga = self.archive(c, true)?;
        let l = self.child_block(&ga, "last_acquired_exhibit")?;
        self.c.set_q(&l, "specimen", key, true)?;
        self.set_str(&l, "from_trade", if from_trade { "yes" } else { "no" })?;
        self.on_action("on_specimen_acquired", &self.scope("country", cid)?, None)?;
        Ok(true)
    }

    /// `empty(x)`: the exhibit emptied
    fn empty(&self, x: &V) -> R<()> {
        self.remove_first(x, "specimen")?;
        self.set_str(x, "exhibit_state", "unlocked")?;
        self.set_str(x, "activated", "no")
    }

    /// `design_size(dv, ctx, e)`: the ship size of a design given by a fleet, a ship, a size or
    /// a global design's name
    fn design_size(&self, dv: Option<&str>, ctx: &Ctx, e: &Stmt) -> R<V> {
        let mut sc = self.target(dv, ctx, e)?;
        if let Some(s) = sc.clone().filter(|s| self.kind_is(s, "fleet")) {
            let f = self.object_of("fleet", self.id(&s))?;
            let ships = if f.truthy() { self.field(&f, "ships")? } else { V::Nil };
            let first = if ships.is_block() {
                match self.c.entry(&ships, 1)? {
                    Some(en) if en.key.is_none() => en.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes())),
                    _ => None,
                }
            } else {
                None
            };
            sc = match first {
                Some(id) => Some(self.scope("ship", id)?),
                None => None,
            };
        }
        if let Some(s) = sc.filter(|s| self.kind_is(s, "ship")) {
            let sh = self.object_of("ship", self.id(&s))?;
            let did = if sh.truthy() { self.c.path(&sh, &["ship_design_implementation", "design"])?.num() } else { None };
            let d = self.object_of("ship_design", did)?;
            let st = if d.truthy() { self.c.blocks(&self.field(&d, "growth_stages")?)?.into_iter().next() } else { None };
            return match st {
                Some(st) => Ok(self.funq(&st, "ship_size")?),
                None => Ok(V::Nil),
            };
        }
        let key = match dv {
            Some(t) => V::s(unq(t)),
            None => V::Nil,
        };
        if key.truthy() && self.def_v("common/ship_sizes", &key)?.is_some() {
            return Ok(key);
        }
        // a global design by name (common/global_ship_designs: ship_design = { name ship_size })
        for (_, d) in self.c.def_folder("common/global_ship_designs")? {
            let b = self.dblock(&d)?;
            if b.truthy() && unq_eq(&self.dfield(&b, "name")?, &key) {
                return Ok(self.dfield(&b, "ship_size")?.unq());
            }
        }
        Ok(V::Nil)
    }
}

// ---------------------------------------------------------------------------------------------
// missions (CMission; the country's events = { missions = { ids } })

/// enable_mission = { name = <key> } (CEnableMissionEffect -> NMissionUtil::AddMissionToCountry
/// [V]): a mission of the type for the scope's country: its scope (the effect's), status active,
/// operator the country, no issuer; with `location = yes` the scope's spatial object; the id added
/// to the country's missions; then on_start. The game's own: mission 0 = { mission scope status =
/// active operator = 0 issuer = 4294967295 }, the country's missions = { 0 }
fn enable_mission(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let mut found = x.country_of(this.as_ref())?;
    if found.is_none() && !this.as_ref().is_some_and(|t| t.is_none()) {
        let (ok, owner) = x.sx.eval_resolve("owner", ctx, e)?;
        if let Some(o) = owner.filter(|o| ok && x.kind_is(o, "country")) {
            let id = nid(&x, &o);
            found = Some((id, x.object("country", id)?));
        }
    }
    let Some((cid, c)) = found.filter(|(_, c)| c.truthy()) else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "name");
    let keyv = key.as_deref().map(V::s).unwrap_or(V::Nil);
    let Some(d) = x.mission_def(&keyv)? else { return Ok(()) };
    let key = key.expect("a mission's key");
    if x.find_mission(cid, &keyv)?.is_some() {
        return Ok(());
    }
    x.holder("mission")?;
    let b = x.new_block()?;
    x.append_quoted(&b, "mission", &key)?;
    let scope = x.ctx_block(ctx)?;
    x.append(&b, "scope", scope)?;
    x.append_str(&b, "status", "active")?;
    if is_text(&x.dfield(&x.dblock(&d)?, "location")?, "yes") {
        if let Some(sys) = x.system_of(this.as_ref())? {
            let loc = x.new_block()?;
            x.append_num(&loc, "type", 0.0)?;
            x.append_num(&loc, "id", sys)?;
            x.append(&b, "location", loc)?;
        }
    }
    x.append_num(&b, "operator", cid)?;
    x.append_num(&b, "issuer", NO_ID)?;
    let id = x.next_id("mission")?;
    x.create("mission", id, &b)?;
    let evb = x.events_block(&c, true)?;
    let l = x.child_block(&evb, "missions")?;
    x.append_value(&l, &V::Num(id), false)?;
    x.mission_effect(&b, "on_start")
}

/// stop_mission = { mission = <key> status = success } (CStopMissionEffect -> NMissionUtil::
/// StopMission [V])
fn stop_mission(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = x.this_country_id(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "mission").map(|s| V::s(&s)).unwrap_or(V::Nil);
    let Some((id, m)) = x.find_mission(cid, &key)? else { return Ok(()) };
    let status = param_text(e, "status").unwrap_or_else(|| "success".into());
    x.end_mission(id, &m, &status)
}

/// add_mission_counter / set_mission_counter = { mission counter amount } (CSetMissionCounter
/// Effect: CCountryEventManager::AccessMissionByType, CObjectiveCounterTracker::SetCount [V])
fn add_mission_counter(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    mission_counter(sx, e, ctx, true)
}

fn set_mission_counter(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    mission_counter(sx, e, ctx, false)
}

fn mission_counter(sx: &Sx, e: &Stmt, ctx: &Ctx, add: bool) -> R<()> {
    let x = Ex::new(sx)?;
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some((id, m)) = x.counter_target(e, ctx)? else { return Ok(()) };
    let counter = param_text(e, "counter");
    let amount = param(e, "amount");
    let (Some(counter), Some(amount)) = (counter, amount) else { return Ok(()) };
    let cur = if add {
        let cb = x.field(&m, "counter")?;
        if cb.is_block() {
            x.fnum(&cb, &counter)?.unwrap_or(0.0)
        } else {
            0.0
        }
    } else {
        0.0
    };
    let v = x.num(amount, ctx)?.floor();
    x.set_counter(id, &m, &counter, cur + v)
}

/// cancel_contract = { refund = yes show_message = yes } (CCancelContractEffect: a contract's
/// CCancelContractCommand [V]): the contract cancelled (on_cancel, on_stop), its cost back to the
/// issuer when refund (the type's `cost` [I])
fn cancel_contract(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let m = x.obj(this.as_ref(), "mission")?;
    if !m.truthy() {
        return Ok(());
    }
    let Some(d) = x.mission_def(&x.funq(&m, "mission")?)? else { return Ok(()) };
    let refund = e.value.text().is_none() && param_text(e, "refund").as_deref() != Some("no");
    if e.value.text() == Some("no") {
        return Ok(());
    }
    let iss = x.fref(&m, "issuer")?;
    let cost = x.dfield(&x.dblock(&d)?, "cost")?;
    if let (true, Some(iss), true) = (refund, iss, cost.is_block()) {
        let c = x.object("country", iss)?;
        let r = if c.truthy() { x.c.path(&c, &["modules", "standard_economy_module", "resources"])? } else { V::Nil };
        if r.is_block() {
            for en in x.c.entries(&cost)? {
                let (Some(k), Some(n)) = (&en.key, en.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes()))) else { continue };
                let cur = x.fnum(&r, k)?.unwrap_or(0.0);
                x.set_num(&r, k, cur + n)?;
            }
        }
    }
    x.end_mission(nid(&x, this.as_ref().expect("a mission")), &m, "cancelled")
}

// ---------------------------------------------------------------------------------------------
// special projects (the country's events = { special_project = { id special_project scope
// coordinate ... } }: engine/script/creation.lua)

/// complete_special_project = { type = <key> location = <target> } (CChangeSpecialProjectEffect
/// <SCompleteSpecialProject>: CCountryEventManager::CompleteSpecialProjectsWithType[AndLocation]
/// [V]): each project of the type (at the location) completed: its on_success in its own scope,
/// taken out with its research, the country's last_completed_special_project [I: the order]
fn complete_special_project(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "type");
    let loc = x.target_of(param(e, "location"), ctx)?;
    let d = match &key {
        Some(k) => match x.mcall::<Value>("engine.script.creation", "special_project_def", k.as_str())? {
            Value::Table(d) => Some(d),
            _ => None,
        },
        None => None,
    };
    let evb = x.events_block(&c, false)?;
    let (Some(d), true) = (d, evb.truthy()) else { return Ok(()) };
    let key = key.expect("a project's key");
    let want = V::s(&key);
    let loc_id = loc.as_ref().map(|l| x.id(l));
    let entries = x.c.entries(&evb)?;
    // (from the last entry to the first)
    let mut done: Vec<(usize, V)> = Vec::new();
    for en in entries.into_iter().rev() {
        if en.key_is("special_project") && en.value.is_block() && unq_eq(&x.field(&en.value, "special_project")?, &want) {
            let co = x.field(&en.value, "coordinate")?;
            let at = if co.is_block() { x.fnum(&co, "id")? } else { None };
            let take = match loc_id {
                None => true,
                Some(lid) => at.is_some() && at == lid,
            };
            if take {
                done.push((en.pos, en.value));
            }
        }
    }
    if done.is_empty() {
        return Ok(());
    }
    let ids = x.lua().create_table()?;
    for (pos, block) in &done {
        if let Some(id) = x.fnum(block, "id")? {
            ids.raw_set(ids.raw_len() + 1, id)?;
        }
        x.c.remove_entry(&evb, *pos)?;
    }
    x.mcall::<()>("engine.script.creation", "remove_project_research", (cid, ids))?;
    x.set_quoted(&c, "last_completed_special_project", &key)?;
    let file = Ex::dfile(&d)?;
    let on_success = x.dfield(&x.dblock(&d)?, "on_success")?;
    for (_, block) in &done {
        let pctx = match x.ctx_of(&x.field(block, "scope")?, file.clone())? {
            Some(p) => p,
            None => x.new_ctx(Some(&x.scope("country", cid)?), None, Value::Nil, file.clone())?,
        };
        x.run(&on_success, Some(&pctx))?;
    }
    Ok(())
}

/// fleet_action_research_special_project = { special_project target } (a fleet order to research
/// the country's project there [I]: the fleet's queued action `research_special_project = {
/// special_project target }`)
fn fleet_action_research_special_project(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "fleet") || e.value.text().is_some() {
        return Ok(());
    }
    let f = x.object_of("fleet", x.id(&this))?;
    let key = param_text(e, "special_project");
    let tg = x.target_of(param(e, "target"), ctx)?;
    let (true, Some(key), Some(tg)) = (f.truthy(), key, tg) else { return Ok(()) };
    let q = x.child_block(&f, "action_queue")?;
    let b = x.new_block()?;
    x.append_quoted(&b, "special_project", &key)?;
    let tb = x.new_block()?;
    let kind = x.kind(&tg);
    x.append_str(&tb, "type", if &*kind == "system" { "galactic_object" } else { &kind })?;
    x.append(&tb, "id", x.id_v(&tg)?)?;
    x.append(&b, "target", tb)?;
    let a = x.new_block()?;
    x.append(&a, "research_special_project", b)?;
    x.c.push(&q, &a)?;
    Ok(())
}

/// create_patron_relation = <patron> (CCreatePatronRelationEffect: CShroudCountryModule::
/// CreatePatronRelation [V]): the relation, when the country has none with the patron
fn create_patron_relation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let cid = x.this_country_id(ctx)?;
    let (Some(cid), Some(patron)) = (cid, e.value.text().map(unq)) else { return Ok(()) };
    x.patron_relation(cid, patron, true)?;
    Ok(())
}

/// set_patron_first_contact_state = { patron state = none/in_progress/completed } (the relation
/// made when needed; its `contact`, completed by default)
fn set_patron_first_contact_state(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = x.this_country_id(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(patron) = param_text(e, "patron") else { return Ok(()) };
    let r = x.patron_relation(cid, &patron, true)?;
    if r.truthy() {
        x.set_str(&r, "contact", &param_text(e, "state").unwrap_or_else(|| "completed".into()))?;
    }
    Ok(())
}

/// enable_patron_first_contact_project = { name patron owner location } (CEnablePatronFirstContact
/// ProjectEffect: EnableSpecialProject, then CShroudCountryModule::RegisterPatronFirstContactProject
/// [V]): the project enabled for the owner (root by default) at the location (this by default),
/// the patron's relation in_progress when it had none
fn enable_patron_first_contact_project(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "name");
    let patron = param_text(e, "patron");
    let owner = match x.target_of(param(e, "owner"), ctx)? {
        Some(o) => Some(o),
        None => x.sx.sfield(ctx, F::Root)?,
    };
    let loc = match x.target_of(param(e, "location"), ctx)? {
        Some(l) => Some(l),
        None => x.this(ctx)?,
    };
    let (Some(key), Some(owner)) = (key, owner) else { return Ok(()) };
    if !x.kind_is(&owner, "country") {
        return Ok(());
    }
    let args = x.lua().create_table()?;
    args.set("country", x.sx.id_of(&owner)?)?;
    args.set("project", key.as_str())?;
    args.set("scope", x.c.lv(&x.ctx_block(ctx)?)?)?;
    if let Some(l) = loc.filter(|l| !l.is_none()) {
        args.set("location", x.scope_lv(Some(&l)))?;
    }
    let effects: Table = x.module("engine.systems")?.get("effects")?;
    let f: Function = effects.get("enable_special_project")?;
    let id = x.c.v(f.call::<Value>(args)?);
    let (true, Some(patron)) = (id.truthy(), patron) else { return Ok(()) };
    let r = x.patron_relation(nid(&x, &owner), &patron, true)?;
    if !r.truthy() {
        return Ok(());
    }
    if x.fis(&r, "contact", "none")? {
        x.set_str(&r, "contact", "in_progress")?;
    }
    x.set(&r, "special_project", id)
}

// ---------------------------------------------------------------------------------------------
// pre-FTL awareness: set_awareness / add_awareness = x (CSetAwarenessEffect / CAddAwarenessEffect
// [V]): only for a pre-FTL country (CCountry +0x1ab9; here its type primitive [I]), else nothing
// (an error logged); CCountry::SetAwareness clamps to [AWARENESS_MIN, AWARENESS_MAX], then
// CheckAwarenessOnActions with the stage it had: on_awareness_level_increase / _decrease when the
// stage moved (the stages' bounds NGameplay AWARENESS_*_LIMIT) [V]; the save's `awareness`

fn set_awareness(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.pre_ftl(ctx)? else { return Ok(()) };
    let v = x.num(e, ctx)?;
    x.set_awareness(cid, &c, v)
}

fn add_awareness(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.pre_ftl(ctx)? else { return Ok(()) };
    let cur = x.fnum(&c, "awareness")?.unwrap_or(0.0);
    let v = x.num(e, ctx)?;
    x.set_awareness(cid, &c, cur + v)
}

// ---------------------------------------------------------------------------------------------
// give_culling_rewards = { design = <key/scope> mult = 1 } (CGiveCullingRewardsEffect: a country
// with a grand archive; the design's space fauna culling_value (its ship size's
// space_fauna_values = { culling_value = { category produces = { <resource> = n } } }) times mult,
// CGrandArchiveCountryModule::GiveCullingRewards [V calls]): the resources added to the country's
// stockpile and the archive's culling_value [I: the rarity draw (WILD_CRITTERS_RARITY_TABLE) not
// modelled]

fn give_culling_rewards(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() || !x.archive(&c, false)?.truthy() {
        return Ok(());
    }
    let size = match param(e, "design") {
        Some(dx) => x.design_size(dx.value.text(), ctx, dx)?,
        None => V::Nil,
    };
    let d = x.def_v("common/ship_sizes", &size)?;
    let cv = match &d {
        Some(d) => {
            let sfv = x.dfield(&x.dblock(d)?, "space_fauna_values")?;
            x.dfield(&sfv, "culling_value")?
        }
        None => V::Nil,
    };
    let produces = if cv.is_block() { x.dfield(&cv, "produces")? } else { V::Nil };
    let V::T(produces) = produces else {
        // (a definition's block is a Lua table; anything else is no block of it)
        return Ok(());
    };
    let d = d.expect("a ship size");
    let mult = match param(e, "mult") {
        Some(mx) => x.num(mx, ctx)?,
        None => 1.0,
    };
    let r = x.c.path(&c, &["modules", "standard_economy_module", "resources"])?;
    if !r.is_block() {
        return Ok(());
    }
    let this = x.this(ctx)?;
    let fctx = x.new_ctx(this.as_ref(), None, Value::Nil, Ex::dfile(&d)?)?;
    let mut total = 0.0;
    for i in 1..=produces.raw_len() {
        let Value::Table(en) = produces.raw_get::<Value>(i)? else { continue };
        let op: Value = en.raw_get("op")?;
        let Value::Table(k) = en.raw_get::<Value>("key")? else { continue };
        if !crate::script::core::truthy(&op) {
            continue;
        }
        let key = k.raw_get::<mlua::String>("text")?.to_string_lossy().to_string();
        let v = x.c.v(x.value_lua(en.raw_get("value")?, &fctx, Value::Table(en.clone()))?).num().unwrap_or(0.0) * mult;
        let cur = x.fnum(&r, &key)?.unwrap_or(0.0);
        x.set_num(&r, &key, cur + v)?;
        total += v;
    }
    let ga = x.archive(&c, true)?;
    let cur = x.fnum(&ga, "culling_value")?.unwrap_or(0.0);
    x.set_num(&ga, "culling_value", cur + total)
}

// ---------------------------------------------------------------------------------------------
// archaeological sites

fn create_archaeological_site(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(key) = e.value.text().map(unq) else { return Ok(()) };
    let this = x.this(ctx)?;
    x.create_site(this.as_ref(), key)?;
    Ok(())
}

/// finish_current_stage / finish_site = yes/no/<country> (CFinishCurrentStageEffect /
/// CFinishArchaeologicalSiteEffect: CArchaeologicalSite::FinishCurrentStage, FireStageEvent with
/// the excavator's (the controller of its fleet) or the given country [V]); finish_site does it
/// for every stage left
fn finish_current_stage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let s = x.site(this.as_ref())?;
    if !s.truthy() {
        return Ok(());
    }
    let (fire, cid) = x.finish_args(e, ctx, &s)?;
    x.finish_stage(nid(&x, this.as_ref().expect("a site")), &s, fire, cid)?;
    Ok(())
}

fn finish_site(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let s = x.site(this.as_ref())?;
    if !s.truthy() {
        return Ok(());
    }
    let (fire, cid) = x.finish_args(e, ctx, &s)?;
    let sid = nid(&x, this.as_ref().expect("a site"));
    for _ in 0..100 {
        if !x.finish_stage(sid, &s, fire, cid)? {
            break;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// cosmic storms (common/storm_types)

/// create_cosmic_storm = { type cosmic_storm_start_position storm_end_position storm_min_radius
/// storm_max_radius storm_max_range } (CCreateCosmicStormEffect: CGameState::TryCreateStorm
/// RandomDirection from the start system [V]): a storm of the type at the start's place, its
/// radii (the effect's, else the type's), not activated, counter 0, its cluster over the systems
/// within its min radius; the save's last_created_cosmic_storm; on_space_storm_created with the
/// system. The game's own (electric_storm at the capital's system): type, start position at the
/// system's place, storm_min_radius 25, storm_max_radius 50, activated = no, counter 0, a cluster
/// of 4 systems, a path of 8 systems from the start. The path, name, colour and speed are the
/// storm manager's [I: not modelled: the path is the start alone]
fn create_cosmic_storm(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "type");
    let keyv = key.as_deref().map(V::s).unwrap_or(V::Nil);
    let Some(d) = x.def_v("common/storm_types", &keyv)? else { return Ok(()) };
    let key = key.expect("a storm type");
    let spx = param(e, "cosmic_storm_start_position").or_else(|| param(e, "storm_start_position"));
    let start = match x.target_of(spx, ctx)? {
        Some(s) => Some(s),
        None => x.this(ctx)?,
    };
    let Some(sys) = x.system_of(start.as_ref())? else { return Ok(()) };
    let xy = x.system_xy(sys)?;
    let db = x.dblock(&d)?;
    let field_num = |k: &str, default: f64| -> R<f64> {
        if let Some(p) = param(e, k) {
            return x.num(p, ctx);
        }
        Ok(x.dfield(&db, k)?.num().unwrap_or(default))
    };
    let minr = field_num("storm_min_radius", 25.0)?;
    let maxr = field_num("storm_max_radius", 50.0)?;
    x.holder("cosmic_storm")?;
    let (px, py) = match xy {
        Some((a, b)) => (V::Num(a), V::Num(b)),
        None => (V::Nil, V::Nil),
    };
    let b = x.new_block()?;
    x.append_quoted(&b, "type", &key)?;
    let pos = x.new_block()?;
    x.append(&pos, "x", px.clone())?;
    x.append(&pos, "y", py.clone())?;
    x.append_num(&pos, "origin", NO_ID)?;
    x.append(&b, "cosmic_storm_start_position", pos)?;
    x.append_num(&b, "storm_current_path_index", 0.0)?;
    x.append_num(&b, "storm_min_radius", minr)?;
    x.append_num(&b, "storm_max_radius", maxr)?;
    x.append_num(&b, "counter", 0.0)?;
    x.append_str(&b, "activated", "no")?;
    let cl = x.new_block()?;
    x.append_quoted(&cl, "id", "0")?;
    let cp = x.new_block()?;
    x.append(&cp, "x", px)?;
    x.append(&cp, "y", py)?;
    x.append_num(&cp, "origin", NO_ID)?;
    x.append(&cl, "position", cp)?;
    x.append_num(&cl, "radius", minr)?;
    let Some((sx_, sy_)) = xy else { return err("attempt to perform arithmetic on upvalue 'x' (a nil value)") };
    let mut objs = Vec::new();
    for id in x.systems_near(sx_, sy_, minr)? {
        objs.push(x.token(&lua_tostring(id))?);
    }
    let objs = x.list_of(objs)?;
    x.append(&cl, "objects", objs)?;
    x.append(&b, "cluster", cl)?;
    x.append_str(&b, "allow_storm_movement", "yes")?;
    x.append_num(&b, "storm_age", 0.0)?;
    let path = x.list_of(vec![x.token(&lua_tostring(sys))?])?;
    x.append(&b, "path", path)?;
    let id = x.next_id("cosmic_storm")?;
    x.create("cosmic_storm", id, &b)?;
    x.set_last_created("last_created_cosmic_storm", id)?;
    x.on_action("on_space_storm_created", &x.scope("system", sys)?, None)
}

/// create_cosmic_storm_influence_field = { radius } (CCreateStormInfluenceFieldEffect: CGameState::
/// CreateStormInfluenceField at the scope's system [V]): a field of the radius (influence 0, not
/// timed); its center the scope's system [I: the game's own run wrote center = 4294967295]; the
/// save's last_created_cosmic_storm_influence_field
fn create_cosmic_storm_influence_field(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    if e.value.text().is_some() {
        return Ok(());
    }
    let sys = x.system_of(x.this(ctx)?.as_ref())?;
    let rx = param(e, "radius");
    let (Some(sys), Some(rx)) = (sys, rx) else { return Ok(()) };
    x.holder("cosmic_storm_influence_field")?;
    let b = x.new_block()?;
    x.append_num(&b, "center", sys)?;
    let r = x.num(rx, ctx)?;
    x.append_num(&b, "radius", r)?;
    let tm = x.new_block()?;
    x.append(&b, "timed_modifier", tm)?;
    x.append_num(&b, "influence", 0.0)?;
    x.append_str(&b, "is_timed_influence_field", "no")?;
    let id = x.next_id("cosmic_storm_influence_field")?;
    x.create("cosmic_storm_influence_field", id, &b)?;
    x.set_last_created("last_created_cosmic_storm_influence_field", id)
}

/// destroy_cosmic_storm_influence_field = { center = <target> } (CDestroyStormInfluenceFieldEffect:
/// CGameState::DestroyStormInfluenceField at the target's system [V]): the fields centred there
fn destroy_cosmic_storm_influence_field(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let cx = if e.value.text().is_some() { Some(e) } else { param(e, "center") };
    let c = match x.target_of(cx, ctx)? {
        Some(c) => Some(c),
        None => x.this(ctx)?,
    };
    let Some(sys) = x.system_of(c.as_ref())? else { return Ok(()) };
    for id in x.all_of("cosmic_storm_influence_field")? {
        let f = x.object("cosmic_storm_influence_field", id)?;
        if x.fref(&f, "center")? == Some(sys) || x.field_center_system(&f)? == Some(sys) {
            x.remove("cosmic_storm_influence_field", id)?;
        }
    }
    Ok(())
}

/// recalculate_storm_influence_field = yes (CRecalculateStormInfluenceFieldsEffect:
/// CCosmicStormInfluenceField::RecalculateAllSystems [V]): the field's systems again, written as
/// its influence_groups = { systems = { ids } } [I: the group's form]. (handlers/economy.lua,
/// loaded after this area, has its own of the same name.)
fn recalculate_storm_influence_field(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let f = x.obj(x.this(ctx)?.as_ref(), "cosmic_storm_influence_field")?;
    if !f.truthy() || e.value.text() == Some("no") {
        return Ok(());
    }
    let mut ids = Vec::new();
    for id in x.field_systems(&f)? {
        ids.push(x.token(&lua_tostring(id))?);
    }
    let ids = x.list_of(ids)?;
    let g = x.new_block()?;
    x.append(&g, "systems", ids)?;
    x.set_block(&f, "influence_groups", &g)
}

// ---------------------------------------------------------------------------------------------
// astral rifts (common/astral_rifts)

/// spawn_astral_rift = { random_pos orbit_distance orbit_angle id relative_to in_place_of
/// init_effect ... } (CSpawnAstralRiftEffect: CGameState::SpawnAstralRiftByKey / CreateNewAstral
/// Rift in the scoped system [V]): a rift at the system's place (the orbit's offset from it [I]),
/// no owner, explorer or leader, status waiting_for_explorer, its type (the id, else none until
/// exploration picks one); the init_effect in the rift's scope; on_astral_rift_spawned. The game's
/// own (riftworld at the capital's system): coordinate { x y origin = the system }, owner,
/// explorer_fleet, leader, explorer none, clues 0, last_roll 0, days_left 90, difficulty 0,
/// event_choice "astral_rift.1", status waiting_for_explorer, type "riftworld", the type's flag
fn spawn_astral_rift(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "system") || !x.object_of("system", x.id(&this))?.truthy() {
        return Ok(());
    }
    // (`p = e.value.text == nil and e.value or {}`: a token value has no parameters)
    let block_value = e.value.text().is_none();
    let p = |k: &str| if block_value { param(e, k) } else { None };
    let pt = |k: &str| if block_value { param_text(e, k) } else { None };
    let key = pt("id").filter(|k| k != "none");
    if let Some(k) = &key {
        if x.def("common/astral_rifts", k)?.is_none() {
            return Ok(());
        }
    }
    let dist = pt("orbit_distance").and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(0.0);
    let angle = pt("orbit_angle").and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(0.0) * (std::f64::consts::PI / 180.0);
    x.holder("astral_rift")?;
    let b = x.new_block()?;
    let nm = x.new_block()?;
    x.append_quoted(&nm, "key", "Astral Rift")?;
    x.append(&b, "name", nm)?;
    let co = x.new_block()?;
    x.append_num(&co, "x", dist * angle.cos())?;
    x.append_num(&co, "y", dist * angle.sin())?;
    x.append(&co, "origin", x.id_v(&this)?)?;
    x.append(&b, "coordinate", co)?;
    for k in ["owner", "explorer_fleet", "leader", "explorer"] {
        x.append_num(&b, k, NO_ID)?;
    }
    x.append_num(&b, "clues", 0.0)?;
    x.append_num(&b, "last_roll", 0.0)?;
    x.append_num(&b, "days_left", 90.0)?;
    x.append_num(&b, "difficulty", 0.0)?;
    x.append_quoted(&b, "event_choice", "astral_rift.1")?;
    x.append_quoted(&b, "on_roll_failed", "")?;
    x.append_num(&b, "fail_probability", 0.0)?;
    x.append_str(&b, "status", "waiting_for_explorer")?;
    if let Some(k) = &key {
        x.append_quoted(&b, "type", k)?;
    }
    let id = x.next_id("astral_rift")?;
    x.create("astral_rift", id, &b)?;
    if let Some(init) = p("init_effect") {
        if let Some(blk) = init.value.block() {
            let rift = x.scope("astral_rift", id)?;
            let ctx2 = x.new_ctx(Some(&rift), Some(&this), Value::Nil, Value::Nil)?;
            x.sx.eval_effect(blk, &ctx2, &[])?;
        }
    }
    x.on_action("on_astral_rift_spawned", &x.scope("astral_rift", id)?, None)
}

/// finish_astral_rift = yes (CFinishAstralRiftEffect): the exploration ended: status completed,
/// the explorer's astral_rifts_completed + 1, on_astral_rift_exploration_complete [I]
fn finish_astral_rift(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let r = x.obj(this.as_ref(), "astral_rift")?;
    if !r.truthy() || e.value.text() == Some("no") {
        return Ok(());
    }
    if x.fis(&r, "status", "completed")? {
        return Ok(());
    }
    x.set_str(&r, "status", "completed")?;
    let c = x.fref(&r, "explorer")?;
    let cb = x.object_of("country", c)?;
    if cb.truthy() {
        let n = x.fnum(&cb, "astral_rifts_completed")?.unwrap_or(0.0);
        x.set_num(&cb, "astral_rifts_completed", n + 1.0)?;
    }
    let from = match c {
        Some(c) => Some(x.scope("country", c)?),
        None => None,
    };
    let this = this.expect("a rift");
    x.on_action("on_astral_rift_exploration_complete", &x.scope("astral_rift", nid(&x, &this))?, from.as_ref())
}

/// set_next_astral_rift_event = { id on_roll_failed fail_probability } (CSetNextAstralRiftEvent
/// Effect: CAstralRift::SetNextEventId, SetRollFailedEventId [V]; the save's event_choice,
/// on_roll_failed, fail_probability)
fn set_next_astral_rift_event(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let r = x.obj(x.this(ctx)?.as_ref(), "astral_rift")?;
    if !r.truthy() || e.value.text().is_some() {
        return Ok(());
    }
    if let Some(id) = param_text(e, "id") {
        x.set_quoted(&r, "event_choice", &id)?;
    }
    if let Some(f) = param_text(e, "on_roll_failed") {
        x.set_quoted(&r, "on_roll_failed", &f)?;
    }
    if let Some(px) = param(e, "fail_probability") {
        let v = x.num(px, ctx)?;
        x.set_num(&r, "fail_probability", v)?;
    }
    Ok(())
}

/// fill_astral_rift_event_pool (CFillAstralRiftEventPoolEffect: CAstralRiftManager::FillAstral
/// RiftEventPool [V]): the pool of starting events refilled with every astral rift type's (the
/// save's astral_rift_event_pool = { "type" ... } [I])
fn fill_astral_rift_event_pool(sx: &Sx, e: &Stmt, _: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    if e.value.text() == Some("no") {
        return Ok(());
    }
    let mut pool = x.meta("astral_rift_event_pool")?;
    if !pool.is_block() {
        let tree = x.c.wget("tree")?;
        pool = x.c.child(&tree, "astral_rift_event_pool")?;
        let meta: Table = x.c.w.get("meta")?;
        meta.set("astral_rift_event_pool", x.c.lv(&pool)?)?;
    }
    let mut have = std::collections::HashSet::new();
    for en in x.c.entries(&pool)? {
        if en.key.is_none() {
            if let Some(t) = en.text.as_deref() {
                have.insert(unq(t).to_string());
            }
        }
    }
    for k in x.keys("common/astral_rifts")? {
        if !have.contains(&k) {
            x.append_value(&pool, &V::s(&k), true)?;
        }
    }
    Ok(())
}

/// perform_astral_action_unlock_check (CPerformAstralActionUnlockCheckEffect: CCountry::
/// PerformAstralActionUnlockCheck [V]): each astral action whose `potential` holds for the country
/// and is not unlocked yet: unlocked (its usage state's `unlocked = yes`) [I: the trigger's name]
fn perform_astral_action_unlock_check(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text() == Some("no") {
        return Ok(());
    }
    let arr = x.child_block(&c, "astral_actions_usage_states_array")?;
    for k in x.keys("common/astral_actions")? {
        let d = x.def("common/astral_actions", &k)?;
        let pot = match &d {
            Some(d) => x.dfield(&x.dblock(d)?, "potential")?,
            None => V::Nil,
        };
        let mut st = x.field(&arr, &k)?;
        let unlocked = st.is_block() && x.fis(&st, "unlocked", "yes")?;
        if unlocked {
            continue;
        }
        let holds = if !pot.is_block() {
            true
        } else {
            let file = match &d {
                Some(d) => Ex::dfile(d)?,
                None => Value::Nil,
            };
            let pctx = x.new_ctx(Some(&x.scope("country", cid)?), None, Value::Nil, file)?;
            x.trigger(&pot, &pctx)?
        };
        if holds {
            if !st.is_block() {
                st = x.c.child(&arr, &k)?;
            }
            x.set_str(&st, "unlocked", "yes")?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the grand archive (CGrandArchiveCountryModule)

/// unlock_exhibit = <category> (CUnlockExhibitEffect: a category of NGameplay SPECIMEN_TYPES, an
/// exhibit more for it up to GRAND_ARCHIVE_EXHIBITS_COUNT [V])
fn unlock_exhibit(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let c = x.this_country(ctx)?;
    let cat = e.value.text().map(unq);
    let (Some((_, c)), Some(cat)) = (c, cat) else { return Ok(()) };
    let types = x.specimen_types()?;
    let known = types.is_empty() || types.iter().any(|t| t == cat);
    if !known {
        return Ok(());
    }
    let cap = x.define("GRAND_ARCHIVE_EXHIBITS_COUNT", 10.0)?;
    let mut n = 0.0;
    let ga = x.archive(&c, false)?;
    if ga.truthy() {
        let want = V::s(cat);
        for id in x.id_list(&ga, "exhibits")? {
            let ex = x.object("exhibit", id)?;
            if ex.truthy() && unq_eq(&x.field(&ex, "type")?, &want) {
                n += 1.0;
            }
        }
    }
    if n >= cap {
        return Ok(());
    }
    x.new_exhibit(&c, cat)
}

/// give_specimen = { key origin targets } (CGiveSpecimenEffect: when the country has a grand
/// archive and not the specimen: AddCollectedSpecimen [V])
fn give_specimen(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "key").map(|s| V::s(&s)).unwrap_or(V::Nil);
    if !x.specimen_def(&key)?.truthy() || !x.archive(&c, false)?.truthy() {
        return Ok(());
    }
    x.collect(cid, &c, &key, false)?;
    Ok(())
}

/// remove_specimen = <specimen/exhibit> (CRemoveSpecimenEffect: HasSpecimen, RemoveSpecimen [V]):
/// the exhibit emptied
fn remove_specimen(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(()) };
    let sc = x.target(e.value.text(), ctx, e)?;
    let mut key = etext(e);
    if let Some(sc) = sc.filter(|s| x.kind_is(s, "exhibit")) {
        let ex = x.object_of("exhibit", x.id(&sc))?;
        key = if ex.truthy() { x.funq(&ex, "specimen")? } else { V::Nil };
    }
    if !key.truthy() {
        return Ok(());
    }
    if let Some(s) = x.has_specimen(&c, &key)? {
        x.empty(&s.block)?;
    }
    Ok(())
}

/// steal_specimens = { who category count show_nofication } (CStealSpecimensEffect [V]): up to
/// count of who's specimens of the category (all / any: every category) the country lacks and has
/// a free exhibit for, drawn one by one (CCrudeRandom::GetFixedPoint), moved
fn steal_specimens(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((cid, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let victim = x.target_of(param(e, "who"), ctx)?;
    let vc = match &victim {
        Some(v) if x.kind_is(v, "country") => x.object_of("country", x.id(v))?,
        _ => V::Nil,
    };
    if !vc.truthy() || !x.archive(&c, false)?.truthy() {
        return Ok(());
    }
    let cat = param_text(e, "category").unwrap_or_else(|| "all".into());
    let count = match param(e, "count") {
        Some(cx) => x.num(cx, ctx)?.floor(),
        None => 1.0,
    };
    let catv = V::s(&cat);
    let mut cands = Vec::new();
    for s in x.specimens_of(&vc)? {
        if (cat == "all" || cat == "any" || x.specimen_type(&s.key)?.lua_eq(&catv)) && x.has_specimen(&c, &s.key)?.is_none() {
            cands.push(s);
        }
    }
    let mut n = 1.0;
    while n <= count {
        if cands.is_empty() {
            break;
        }
        let i = x.pick(cands.len() as f64)?.unwrap_or(1.0) as usize;
        let s = cands.remove(i - 1);
        if x.collect(cid, &c, &s.key, false)? {
            x.empty(&s.block)?;
        }
        n += 1.0;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// anomalies: spawn_random_anomaly = { target surveyor } (CSpawnRandomAnomalyEffect: a category
// valid for the planet, CPlanet::OnSurvey's draw, the anomaly set for the target country [V]): a
// category of common/anomalies whose spawn_chance is above 0 on the planet, by its spawn_chance
// (one draw [I]), as add_anomaly writes it (engine/script/objects_galaxy.lua)

fn spawn_random_anomaly(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    let p = if x.kind_is(&this, "planet") { x.object_of("planet", x.id(&this))? } else { V::Nil };
    if !p.truthy() || x.field(&p, "anomaly")?.truthy() {
        return Ok(());
    }
    let mut cands: Vec<(String, f64)> = Vec::new();
    let mut total = 0.0;
    let pctx = x.sx.twin(&x.ctx_of_scope(&this)?)?;
    let weight: Function = x.sx.m.get("weight")?;
    for k in x.keys("common/anomalies")? {
        let sc = match x.def("common/anomalies", &k)? {
            Some(d) => x.dfield(&x.dblock(&d)?, "spawn_chance")?,
            None => V::Nil,
        };
        if sc.is_block() {
            // (a weight block: base 0, its modifiers' add / factor: simscript.eval's weight)
            let w = match weight.call::<Value>((x.c.lv(&sc)?, pctx.clone(), 0.0)) {
                Ok(w) => x.c.v(w).num().unwrap_or(0.0),
                Err(_) => 0.0,
            };
            if w > 0.0 {
                cands.push((k, w));
                total += w;
            }
        }
    }
    if total <= 0.0 {
        return Ok(());
    }
    let Some(pk) = x.pick((total * 1000.0).floor())? else { return err("attempt to perform arithmetic on a nil value") };
    let mut r = (pk - 1.0) / 1000.0;
    let mut cat = cands.last().expect("a candidate").0.clone();
    for (k, w) in &cands {
        r -= w;
        if r < 0.0 {
            cat = k.clone();
            break;
        }
    }
    if x.field(&p, "anomaly")?.truthy() {
        x.set_str(&p, "anomaly", &cat)?;
    } else {
        x.append_quoted(&p, "anomaly", &cat)?;
    }
    let tg = if e.value.text().is_none() { x.target_of(param(e, "target"), ctx)? } else { None };
    if let Some(tg) = tg.filter(|t| x.kind_is(t, "country")) {
        x.set(&p, "anomaly_owner", x.id_v(&tg)?)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// bypass_event / pop_faction_event = { id days random scopes } (the events of those scopes, fired
// as country_event's: simscript/events.lua's fire_event_effect)

fn fire_event_effect(sx: &Sx, k: &str, e: &Stmt, ctx: &Ctx) -> R<()> {
    if let Value::Function(f) = sx.m.get::<Value>("fire_event_effect")? {
        f.call::<Value>((k, sx.lh(&e.lua)?, sx.twin(ctx)?))?;
    }
    Ok(())
}

fn bypass_event(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    fire_event_effect(sx, "bypass_event", e, ctx)
}

fn pop_faction_event(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    fire_event_effect(sx, "pop_faction_event", e, ctx)
}

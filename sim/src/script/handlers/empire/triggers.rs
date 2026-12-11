//! `simscript/handlers/empire_triggers.lua`: the empire's triggers (species and traits, leaders,
//! the council, policies, civics and the government, ethics, pop groups and factions).
//! docs/script_empire.md has each one's class.
//!
//! A trigger asked for its number (eval.TVAL, complex_trigger_modifier) runs in value mode
//! (`super::value_mode`): it returns the number it would compare instead of comparing.

use std::rc::Rc;

use mlua::{Function, Table, Value as Lv};

use super::{dblock, dhas, dstmt, dtext, param, set_value_mode, text_of, unq, value_mode, word, yes, Ex, Res, NO_ID};
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::{Id, Scope};
use crate::script::tree::{Block as SBlock, Op, Stmt, Val};
use crate::world::{lua_tonumber, lua_tostring, Block, Value as W};

// ---------------------------------------------------------------------------------------------
// what the triggers share

/// `unq(v)` of a value read: nil, a string (unquoted), or something else (a number, a block),
/// which equals no string
#[derive(Clone, PartialEq)]
enum Uv {
    Nil,
    Str(String),
    Other,
}

impl Uv {
    fn is(&self, s: &str) -> bool {
        matches!(self, Uv::Str(x) if x == s)
    }
    /// `unq(v) or default`
    fn or(self, d: &str) -> Uv {
        match self {
            Uv::Nil => Uv::Str(d.to_string()),
            x => x,
        }
    }
    /// `unq(v) == want`, want possibly nil
    fn eq_opt(&self, want: Option<&str>) -> bool {
        match want {
            Some(w) => self.is(w),
            None => *self == Uv::Nil,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            Uv::Str(s) => Some(s),
            _ => None,
        }
    }
}

impl Ex<'_> {
    fn uv(&self, v: Option<W>) -> Uv {
        match v {
            None => Uv::Nil,
            Some(W::Text(t)) => Uv::Str(unq(&self.w.str(t))),
            Some(_) => Uv::Other,
        }
    }
    fn fuv(&self, o: Option<Block>, key: &str) -> Uv {
        self.uv(self.field(o, key))
    }
    /// `sc.id` as a text (a trait scope's key)
    fn tid(&self, sc: &Scope) -> Option<String> {
        match &self.sx.scopes.borrow().get(sc).id {
            Id::Text(t) => Some(t.to_string()),
            _ => None,
        }
    }
    /// `tostring(field(o, key))`'s days (`days_of`)
    fn fdays(&self, o: Option<Block>, key: &str) -> Option<f64> {
        let t = self.tostr(self.field(o, key)).unwrap_or_default();
        super::days_of(&t)
    }
    /// `L(sc)`: the leader of a leader scope
    fn leader_of(&self, sc: &Scope) -> Option<Block> {
        if self.is(sc, "leader") {
            self.leader(self.nid(sc))
        } else {
            None
        }
    }
    /// `C(sc)`: the country of a country scope
    fn country_scope(&self, sc: &Scope) -> Option<Block> {
        if self.is(sc, "country") {
            self.obj("country", self.nid(sc))
        } else {
            None
        }
    }
    /// `species_has_happiness(sid, cid)`: the game rule (CCountry::SpeciesHasHappiness @23b6580
    /// [V]): this the species, from the country (none without an owner)
    fn species_has_happiness(&self, sid: f64, cid: Option<f64>) -> R<bool> {
        let this = self.sx.scope_value(&Some(self.s("species", sid)?));
        self.rule("species_has_happiness", this, self.country_value(cid)?)
    }
    /// `unq(dfield(b, key))` with a block as a value no text equals
    fn dval(&self, b: Option<&SBlock>, key: &str) -> Uv {
        match b.and_then(|b| dstmt(b, key)) {
            None => Uv::Nil,
            Some(x) => match &x.value {
                Val::Text(t) => Uv::Str(unq(&t.s)),
                Val::Block(_) => Uv::Other,
            },
        }
    }
    /// The sum of a planet's pop group sizes by species, in the order first met.
    fn planet_species_pops(&self, sc: &Scope) -> R<Vec<(f64, f64)>> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        for g in self.pop_groups(sc)? {
            if let Some(s) = self.group_species(g) {
                let n = self.group_size(g);
                match out.iter_mut().find(|x| x.0 == s) {
                    Some(x) => x.1 += n,
                    None => out.push((s, n)),
                }
            }
        }
        Ok(out)
    }
    /// `world.object(kind, id)` through engine.world (its KINDS as they are now)
    fn lua_object(&self, sc: &Scope) -> R<Option<Block>> {
        let (k, i) = self.sx.kind_id(sc)?;
        let f: Function = self.lw()?.get("object")?;
        let v: Lv = f.call((k, i))?;
        self.block_of(&v)
    }
}

/// `trunc(x)`: towards 0
fn trunc(x: f64) -> f64 {
    if x < 0.0 {
        -(-x).floor()
    } else {
        x.floor()
    }
}

/// eval.lua's compare with a value: `compare(v, x.op, eval.value(x.value, ctx, x))`
fn cmpx(x: &Ex, v: f64, s: &Stmt, ctx: &Ctx) -> R<bool> {
    x.cmp(v, s, ctx)
}

/// The scope a trigger is asked of, checked against its kinds (an error without one, as the Lua's
/// `sc.kind` raises)
fn kinds_ok(sx: &Sx, sc: &Scope, kinds: &[&str]) -> bool {
    kinds.iter().any(|k| sx.kind_is(sc, k))
}

type NumF = fn(&Ex, Option<&Scope>) -> R<Option<f64>>;

/// `numeric(name, kinds, value)`'s trigger
fn num_trig(sx: &Sx, e: &Stmt, ctx: &Ctx, kinds: &[&str], f: NumF) -> R<bool> {
    let sc = if kinds.is_empty() { sx.this(ctx)? } else { Some(sx.this_some(ctx)?) };
    if !kinds.is_empty() && !kinds_ok(sx, sc.as_ref().unwrap(), kinds) {
        return Ok(false);
    }
    sx.sync()?;
    let x = Ex::new(sx)?;
    let v = f(&x, sc.as_ref())?;
    x.compare_value(v, e, ctx)
}

/// and its value (`trigger:<name>`; 0 for another scope or no number)
fn num_val(sx: &Sx, ctx: &Ctx, kinds: &[&str], f: NumF) -> R<Option<f64>> {
    let sc = if kinds.is_empty() { sx.this(ctx)? } else { Some(sx.this_some(ctx)?) };
    if !kinds.is_empty() && !kinds_ok(sx, sc.as_ref().unwrap(), kinds) {
        return Ok(Some(0.0));
    }
    sx.sync()?;
    let x = Ex::new(sx)?;
    Ok(Some(f(&x, sc.as_ref())?.unwrap_or(0.0)))
}

/// A numeric trigger on some scope kinds (none: any), also a value.
macro_rules! numeric {
    ($b:ident, $name:literal, $kinds:expr, $f:expr) => {{
        $b.trigger($name, |sx, e, ctx| num_trig(sx, e, ctx, $kinds, $f));
        $b.value($name, |sx, ctx, _| num_val(sx, ctx, $kinds, $f));
    }};
}

type BoolF = fn(&Ex, &Scope) -> R<Option<bool>>;

/// `boolean(name, kinds, f)`: a yes/no trigger (None: false for both yes and no)
fn bool_trig(sx: &Sx, e: &Stmt, ctx: &Ctx, kinds: &[&str], f: BoolF) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    if !kinds_ok(sx, &sc, kinds) {
        return Ok(false);
    }
    sx.sync()?;
    let x = Ex::new(sx)?;
    Ok(match f(&x, &sc)? {
        None => false,
        Some(r) => r == yes(e),
    })
}

macro_rules! boolean {
    ($b:ident, $name:literal, $kinds:expr, $f:expr) => {{
        $b.trigger($name, |sx, e, ctx| bool_trig(sx, e, ctx, $kinds, $f));
    }};
}

type ResF = fn(&Sx, &Stmt, &Ctx) -> R<Res>;

/// The trigger of a keyword that is also a value: its number (value mode) is a true answer.
fn res_trig(sx: &Sx, e: &Stmt, ctx: &Ctx, f: ResF) -> R<bool> {
    Ok(match f(sx, e, ctx)? {
        Res::Bool(b) => b,
        Res::Num(_) => true,
    })
}

/// `as_value(name)`: eval.TVAL[name](ctx, e) runs the trigger in value mode (an error, or no
/// number: 0)
fn as_value(sx: &Sx, ctx: &Ctx, e: Option<&Table>, f: ResF) -> R<Option<f64>> {
    let Some(t) = e else { return Ok(Some(0.0)) };
    let v: Lv = t.get("value")?;
    match &v {
        Lv::Table(vt) => {
            if truthy(&vt.get::<Lv>("text")?) {
                return Ok(Some(0.0));
            }
        }
        other => return err(format!("attempt to index field 'value' (a {} value)", other.type_name())),
    }
    set_value_mode(true);
    let r = sx.stmt(t).and_then(|st| f(sx, &st, ctx));
    set_value_mode(false);
    Ok(Some(match r {
        Ok(Res::Num(n)) => n,
        _ => 0.0,
    }))
}

macro_rules! valued {
    ($b:ident, $name:literal, $f:expr) => {{
        $b.trigger($name, |sx, e, ctx| res_trig(sx, e, ctx, $f));
        $b.value($name, |sx, ctx, e| as_value(sx, ctx, e, $f));
    }};
}

const TRAIT_SCOPES: &[&str] = &["country", "pop", "pop_group", "leader", "species"];
const PLANETS: &[&str] = &["planet", "ship", "colony"];
const POPS: &[&str] = &["pop", "pop_group"];
const ANY: &[&str] = &[];

pub fn register(b: &mut Builder) {
    leaders(b);
    traits(b);
    species(b);
    planets(b);
    pops(b);
    countries(b);
    galaxy(b);
}

// ---------------------------------------------------------------------------------------------
// leaders

fn sc_leader(x: &Ex, sc: Option<&Scope>) -> Option<Block> {
    x.leader_of(sc?)
}

fn leaders(b: &mut Builder) {
    // leader_age (CLeaderAgeTrigger): the leader's `age`
    numeric!(b, "leader_age", &["leader"], |x, sc| Ok(sc_leader(x, sc).map(|l| x.num(Some(l), "age"))));
    // has_experience (CHasExperienceTrigger): `experience`
    numeric!(b, "has_experience", &["leader"], |x, sc| Ok(sc_leader(x, sc).map(|l| x.num(Some(l), "experience"))));
    // has_total_skill (CHasTotalSkillTrigger): the level and its bonus (level + bonus_skill_level)
    numeric!(b, "has_total_skill", &["leader"], |x, sc| {
        Ok(sc_leader(x, sc).map(|l| x.num(Some(l), "level") + x.num(Some(l), "bonus_skill_level")))
    });
    // leader_years_of_service (CLeaderYearsOfServiceTrigger): whole years since the leader was
    // recruited (recruitment_date, else date)
    numeric!(b, "leader_years_of_service", &["leader"], |x, sc| {
        let Some(l) = sc_leader(x, sc) else { return Ok(None) };
        let d = x.fdays(Some(l), "recruitment_date").or_else(|| x.fdays(Some(l), "date"));
        let Some(d) = d else { return Ok(Some(0.0)) };
        Ok(Some(((x.now_days()? - d) / 360.0).floor()))
    });
    // leader_lifespan (CLeaderLifespanTrigger @3b91630 → CLeader::GetLifespan @1d13600 [V]):
    // trunc((LEADER_LIFESPAN_DEATH_CHANCE_AGE + trunc(leader_lifespan_add) +
    // trunc(<class>_lifespan_add)) x (1 + leader_lifespan_mult + <class>_lifespan_mult + (organic:
    // leader_organic_lifespan_mult))), the leader's modifiers [the organic test, the game rule
    // is_leader_organic: not a robotic species I]
    numeric!(b, "leader_lifespan", &["leader"], |x, sc| {
        let Some(l) = sc_leader(x, sc) else { return Ok(None) };
        let id = x.nid(sc.unwrap()).unwrap_or(f64::NAN);
        let class = x.tostr(x.field(Some(l), "class")).map(|t| unq(&t)).unwrap_or_default();
        let add = trunc(x.modifier("leader", id, "leader_lifespan_add")?) + trunc(x.modifier("leader", id, &format!("{class}_lifespan_add"))?);
        let mut mult = 1.0 + x.modifier("leader", id, "leader_lifespan_mult")? + x.modifier("leader", id, &format!("{class}_lifespan_mult"))?;
        if let Some(sid) = x.fnum(Some(l), "species") {
            if !x.robotic_archetype(&x.archetype_of(sid)?)? {
                mult += x.modifier("leader", id, "leader_organic_lifespan_mult")?;
            }
        }
        Ok(Some(trunc((x.define_num("NGameplay", "LEADER_LIFESPAN_DEATH_CHANCE_AGE", 80.0)? + add) * mult)))
    });
    // gender = female/male/indeterminable (CGenderTrigger): the leader's `gender`
    b.trigger("gender", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let l = x.leader_of(&x.this(ctx)?);
        let (Some(l), Some(v)) = (l, word(e)) else { return Ok(false) };
        Ok(x.fuv(Some(l), "gender").or("indeterminable").is(&v))
    });
    // has_ruler_trait = <trait> (CHasRulerTraitTrigger): the trait among the leader's traits (its
    // ruler traits are kept with the others)
    b.trigger("has_ruler_trait", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let l = x.leader_of(&x.this(ctx)?);
        let (Some(l), Some(v)) = (l, word(e)) else { return Ok(false) };
        Ok(x.leader_traits(Some(l)).contains(&v))
    });
    // is_idle (CIsIdleTrigger @3b93250 → CLeader::IsIdle @1d0d4f0 [V]): not idle when its location
    // holds it (a colony's governor, a ship's leader); for a country that cannot change its
    // councillors (game rule can_country_change_councilors) not when it is the ruler or on the
    // council; else idle unless it is the ruler [I: the envoy, federation and community posts not
    // read]
    boolean!(b, "is_idle", &["leader"], |x, sc| {
        let Some(l) = x.leader_of(sc) else { return Ok(None) };
        let me = x.nid(sc);
        if let Some(loc) = x.fblock(Some(l), "location") {
            let t = x.fuv(Some(loc), "type");
            let id = x.fnum(Some(loc), "id");
            if t.is("planet") && x.fnum(x.obj("colony", id), "governor") == me {
                return Ok(Some(false));
            }
            if t.is("ship") && x.fnum(x.obj("ship", id), "leader") == me {
                return Ok(Some(false));
            }
        }
        let cid = x.fnum(Some(l), "country");
        let c = x.obj("country", cid);
        let ruler = c.is_some() && x.fnum(c, "ruler") == me;
        if c.is_some() {
            let this = x.country_value(cid)?;
            if !x.rule("can_country_change_councilors", this, Lv::Nil)? {
                if ruler {
                    return Ok(Some(false));
                }
                if let Some(cl) = x.fblock(Some(l), "council_location") {
                    if x.fnum(Some(cl), "id").is_some_and(|i| i != NO_ID) {
                        return Ok(Some(false));
                    }
                }
            }
        }
        Ok(Some(!ruler))
    });
    // num_candidate_supported (CNumCandidateSupported @3bfba20 [V]): the times the country's
    // election supported the leader (CElection::GetNumTimesLeaderSupported); no election: 0 [I:
    // the election's save form not read: 0]
    numeric!(b, "num_candidate_supported", &["leader"], |x, sc| {
        let Some(l) = sc_leader(x, sc) else { return Ok(None) };
        let me = x.nid(sc.unwrap());
        let c = x.obj("country", x.fnum(Some(l), "country"));
        if c.is_none() {
            return Ok(None);
        }
        let Some(el) = x.fblock(c, "election") else { return Ok(Some(0.0)) };
        let ids = x.list(Some(el), "leaders");
        let counts = x.list(Some(el), "supported");
        for (i, id) in ids.iter().enumerate() {
            if lua_tonumber(id.as_bytes()).is_some() && lua_tonumber(id.as_bytes()) == me {
                return Ok(Some(counts.get(i).and_then(|c| lua_tonumber(c.as_bytes())).unwrap_or(0.0)));
            }
        }
        Ok(Some(0.0))
    });
    valued!(b, "num_leader_traits", num_leader_traits);
}

/// `tri(x)`: yes, no, or nil
fn tri(x: Option<&Rc<Stmt>>) -> Option<bool> {
    match text_of(x).as_deref() {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        _ => None,
    }
}

/// num_leader_traits = { value is_councilor negative count_tiers contains_modifier is_subclass }
/// (CNumLeaderTraitsTrigger @3b98c00 [V]): the leader's traits that pass the filters (each yes,
/// no or any): negative and is_subclass the trait's leader_trait_type (negative, subclass),
/// is_councilor its councilor modifier blocks, contains_modifier a modifier whose name holds the
/// string (type yes by default [I]); count_tiers adds each trait's tiers
fn num_leader_traits(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    let x = Ex::new(sx)?;
    let Some(l) = x.leader_of(&x.this(ctx)?) else { return Ok(Res::Bool(false)) };
    let is_councilor = tri(param(e, "is_councilor"));
    let negative = tri(param(e, "negative"));
    let is_subclass = tri(param(e, "is_subclass"));
    let count_tiers = text_of(param(e, "count_tiers")).as_deref() == Some("yes");
    let mut cm_string: Option<String> = None;
    let mut cm_type: Option<bool> = None;
    if let Some(cm) = param(e, "contains_modifier") {
        if cm.value.text().is_none() {
            cm_string = text_of(param(cm, "string"));
            cm_type = match param(cm, "type") {
                Some(t) => tri(Some(t)),
                None => Some(true),
            };
        }
    }
    let mut n = 0.0;
    for t in x.leader_traits(Some(l)) {
        let d = x.trait_def(&t)?;
        let b = d.as_ref().map(|d| &*d.block);
        let mut ok = b.is_some();
        let inline = |k: &str| -> Uv {
            match dblock(b, "inline_script") {
                Some(is) => x.dval(Some(is), k),
                None => Uv::Nil,
            }
        };
        if ok {
            if let Some(want) = is_councilor {
                ok = (inline("COUNCIL").is("yes") || dhas(b, "councilor_modifier")) == want;
            }
        }
        let ltype = if b.is_some() {
            match x.dval(b, "leader_trait_type") {
                Uv::Nil => inline("RARITY"),
                v => v,
            }
        } else {
            Uv::Nil
        };
        if ok {
            if let Some(want) = negative {
                ok = ltype.is("negative") == want;
            }
        }
        if ok {
            if let Some(want) = is_subclass {
                ok = ltype.is("subclass") == want;
            }
        }
        if ok {
            if let Some(s) = &cm_string {
                let mut has = false;
                for mk in ["modifier", "councilor_modifier", "self_modifier", "triggered_modifier"] {
                    if let Some(m) = dblock(b, mk) {
                        for st in &m.stmts {
                            if st.key.contains(s.as_str()) {
                                has = true;
                            }
                        }
                    }
                }
                if let Some(want) = cm_type {
                    ok = has == want;
                }
            }
        }
        if ok {
            n += if count_tiers { inline("TIER").str().and_then(|t| lua_tonumber(t.as_bytes())).unwrap_or(1.0) } else { 1.0 };
        }
    }
    if value_mode() {
        return Ok(Res::Num(n));
    }
    Ok(x.compare_value(Some(n), e, ctx)?.into())
}

// ---------------------------------------------------------------------------------------------
// traits of species and pops

/// the traits a trait-count trigger reads: a leader's own; a species', a pop group's species', a
/// country's founder species' [I: a leader's per docs]
fn traits_for(x: &Ex, sc: &Scope) -> R<Option<Vec<String>>> {
    if x.is(sc, "leader") {
        return Ok(x.leader(x.nid(sc)).map(|l| x.leader_traits(Some(l))));
    }
    Ok(x.species_of(Some(sc))?.map(|sid| x.species_traits(sid)))
}

/// (positive / negative: the cost in the trigger's scope; trait points: CTrait::GetCost with the
/// scope's country: the country, a pop group's owner, a leader's owner, none for a species
/// [V @3b97e20, @20f5240])
fn trait_cost_in(x: &Ex, sc: &Scope, t: &str) -> R<f64> {
    if x.is(sc, "species") {
        return x.trait_cost(t, None);
    }
    x.trait_cost(t, x.country_of(Some(sc))?)
}

fn count_traits(x: &Ex, sc: Option<&Scope>, test: fn(f64) -> bool) -> R<Option<f64>> {
    let sc = sc.unwrap();
    let Some(ts) = traits_for(x, sc)? else { return Ok(None) };
    let mut n = 0.0;
    for t in ts {
        if test(trait_cost_in(x, sc, &t)?) {
            n += 1.0;
        }
    }
    Ok(Some(n))
}

fn traits(b: &mut Builder) {
    // num_positive_traits / num_negative_traits (cost > 0 / < 0), num_trait_points (the costs)
    numeric!(b, "num_positive_traits", TRAIT_SCOPES, |x, sc| count_traits(x, sc, |c| c > 0.0));
    numeric!(b, "num_negative_traits", TRAIT_SCOPES, |x, sc| count_traits(x, sc, |c| c < 0.0));
    numeric!(b, "num_trait_points", TRAIT_SCOPES, |x, sc| {
        let sc = sc.unwrap();
        let Some(ts) = traits_for(x, sc)? else { return Ok(None) };
        let mut n = 0.0;
        for t in ts {
            n += trait_cost_in(x, sc, &t)?;
        }
        Ok(Some(n))
    });
    valued!(b, "count_species_traits", count_species_traits);
    b.trigger("trait_has_all_tags", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(tags) = trait_tags(&x, &x.this(ctx)?)? else { return Ok(false) };
        let Some(v) = e.value.block() else { return Ok(false) };
        Ok(x.tokens(Some(v))?.iter().all(|t| tags.contains(t)))
    });
    b.trigger("trait_has_any_tag", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(tags) = trait_tags(&x, &x.this(ctx)?)? else { return Ok(false) };
        let Some(v) = e.value.block() else { return Ok(false) };
        Ok(x.tokens(Some(v))?.iter().any(|t| tags.contains(t)))
    });
}

/// count_species_traits = { limit category cost count } (CCountSpeciesTraitsTrigger): the
/// species' traits that pass the limit (in the trait's scope), of the category, of the cost
fn count_species_traits(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    let x = Ex::new(sx)?;
    let this = sx.this(ctx)?;
    let Some(sid) = x.species_of(this.as_ref())? else { return Ok(Res::Bool(false)) };
    if e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let cat = text_of(param(e, "category"));
    let cost = param(e, "cost");
    let limit = param(e, "limit").and_then(|l| l.value.block());
    let mut n = 0.0;
    for t in x.species_traits(sid) {
        let d = x.trait_def(&t)?;
        let b = d.as_ref().map(|d| &*d.block);
        let mut ok = b.is_some();
        if ok {
            if let Some(cat) = &cat {
                ok = x.dval(b, "category").is(cat);
            }
        }
        if ok {
            if let Some(c) = cost {
                let v = x.trait_cost(&t, x.country_of(this.as_ref())?)?;
                ok = cmpx(&x, v, c, ctx)?;
            }
        }
        if ok {
            if let Some(l) = limit {
                ok = sx.eval_trigger(l, &sx.push(ctx, Some(x.s_text("trait", &t)?)), &[])?;
            }
        }
        if ok {
            n += 1.0;
        }
    }
    if value_mode() {
        return Ok(Res::Num(n));
    }
    let Some(c) = param(e, "count") else { return Ok(Res::Bool(n > 0.0)) };
    Ok(cmpx(&x, n, c, ctx)?.into())
}

/// trait_has_all_tags / trait_has_any_tag = { tags } (a trait scope): the trait's `tags`
fn trait_tags(x: &Ex, sc: &Scope) -> R<Option<Vec<String>>> {
    if !x.is(sc, "trait") {
        return Ok(None);
    }
    let d = match x.tid(sc) {
        Some(k) => x.trait_def(&k)?,
        None => None,
    };
    Ok(Some(x.tokens(dblock(d.as_ref().map(|d| &*d.block), "tags").map(|b| &**b))?))
}

// ---------------------------------------------------------------------------------------------
// species

fn species(b: &mut Builder) {
    // species_gender = female/male/indeterminable/not_set (CSpeciesGenderTrigger): the species'
    // `gender` (none: not_set)
    b.trigger("species_gender", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let (true, Some(v)) = (x.is(&this, "species"), word(e)) else { return Ok(false) };
        Ok(x.fuv(x.species(x.nid(&this)), "gender").or("not_set").is(&v))
    });
    // uplift_is_archetype = <archetype> (CUpliftIsArchetypeTrigger @3c3b320 [V]): the archetype of
    // the class the species' class is uplifted into (`uplifted_into`); none: false (no inversion)
    b.trigger("uplift_is_archetype", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let (true, Some(v)) = (x.is(&this, "species"), word(e)) else { return Ok(false) };
        let class = x.fuv(x.species(x.nid(&this)), "class");
        let cb = x.def_block("common/species_classes", class.str())?;
        let into = x.dval(cb.as_deref(), "uplifted_into");
        match into {
            Uv::Nil => Ok(false),
            Uv::Str(s) => Ok(x.class_archetype(Some(&s))? == v),
            // (a block: no definition is found under it)
            Uv::Other => Ok(x.class_archetype(None)? == v),
        }
    });
    // species_has_happiness_with_owner = <country> (CSpeciesHasHappinessTrigger @3be3e50 [V]):
    // the game rule species_has_happiness; an invalid country or species: false; `= no` not
    // applied
    b.trigger("species_has_happiness_with_owner", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if !x.is(&this, "species") || x.species(x.nid(&this)).is_none() {
            return Ok(false);
        }
        let sc = x.target(Some(e), ctx)?;
        let Some(cid) = sc.as_ref().and_then(|s| x.id_if(s, "country")) else { return Ok(false) };
        if x.obj("country", Some(cid)).is_none() {
            return Ok(false);
        }
        x.species_has_happiness(x.nid(&this).unwrap(), Some(cid))
    });
    // inherits_parent_rights (CInheritsParentRights @3b8da40 [V]): a sub-species' (base_ref)
    // `inherit_parent_rights`; a base species: false; no pop group nor species: (value ~= yes)
    b.trigger("inherits_parent_rights", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let sc = x.this(ctx)?;
        if !x.is(&sc, "pop_group") && !x.is(&sc, "species") {
            return Ok(false);
        }
        let sid = x.species_of(Some(&sc))?;
        let Some(s) = x.species(sid) else { return Ok(!yes(e)) };
        let base = x.fnum(Some(s), "base_ref");
        let r = base.is_some() && x.species(base).is_some() && x.fis(Some(s), "inherit_parent_rights", "yes");
        Ok(r == yes(e))
    });
    // is_robot_pop (CIsRobotPopTrigger): the pop group's species is robotic (its archetype)
    boolean!(b, "is_robot_pop", POPS, |x, sc| {
        let Some(sid) = x.species_of(Some(sc))? else { return Ok(None) };
        Ok(Some(x.robotic_archetype(&x.archetype_of(sid)?)?))
    });
    // is_default_species = <species> (CIsDefaultSpeciesTrigger): the country's default of the
    // species' group (default_species map; the built species for its base; the base itself)
    b.trigger("is_default_species", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let c = x.country_scope(&this);
        let sc = x.target(Some(e), ctx)?;
        let (Some(c), Some(sc)) = (c, sc) else { return Ok(false) };
        if !x.is(&sc, "species") {
            return Ok(false);
        }
        let sid = x.nid(&sc);
        let base = sid.and_then(|s| x.base_of(s));
        let map = x.fblock(Some(c), "default_species");
        let key = match base {
            Some(b) => lua_tostring(b),
            None => "nil".into(),
        };
        let mut d = map.and_then(|m| x.fnum(Some(m), &key));
        if d.is_none() {
            let built = x.fnum(Some(c), "built_species_ref");
            d = match built {
                Some(bs) if Some(bs) == sid || x.base_of(bs) == base => Some(bs),
                _ => base,
            };
        }
        Ok(d.is_some() && d == sid)
    });
}

// ---------------------------------------------------------------------------------------------
// planets and their pops

/// has_current_purge (CPlanetPurgingPopsTrigger @3be2ef0 → CColony::IsPurging [V]): a pop group
/// of the colony not killed and being purged: its species' rights in the owner say purge
/// (CPopGroup::IsBeingPurged: the citizenship's purge; a pre-sapient's: the pre-sapient policy
/// [I: not read, false])
fn being_purged(x: &Ex, g: f64, cid: Option<f64>) -> R<bool> {
    let Some(sid) = x.group_species(g) else { return Ok(false) };
    if x.archetype_of(sid)? == "PRESAPIENT" {
        return Ok(false);
    }
    let entry = cid.and_then(|c| x.rights_entry(c, Some(sid)));
    let cit = match entry {
        Some(en) => x.fuv(Some(en), "citizenship"),
        None => Uv::Nil,
    };
    let b = match &cit {
        Uv::Str(c) => x.def_block("common/species_rights/citizenship_types", Some(c))?,
        _ => None,
    };
    if b.is_some() && dhas(b.as_deref(), "purge") {
        return Ok(dtext(b.as_deref(), "purge") == Some("yes"));
    }
    Ok(cit.is("citizenship_purge"))
}

/// organic_pops_last_month_growth / artificial_pops_last_month_growth: the planet's pop groups'
/// last_month_growth of organic / robotic species
fn growth(x: &Ex, sc: Option<&Scope>, robotic: bool) -> R<Option<f64>> {
    let sc = sc.unwrap();
    if !x.is(sc, "planet") {
        return Ok(None);
    }
    let mut n = 0.0;
    for g in x.pop_groups(sc)? {
        if let Some(s) = x.group_species(g) {
            if x.robotic_archetype(&x.archetype_of(s)?)? == robotic {
                let v = x.num(x.group(g), "last_month_growth");
                if v > 0.0 {
                    n += v;
                }
            }
        }
    }
    Ok(Some(n))
}

/// `eth:gsub("^ethic_fanatic_", "ethic_")`
fn regular(eth: &str) -> String {
    match eth.strip_prefix("ethic_fanatic_") {
        Some(rest) => format!("ethic_{rest}"),
        None => eth.to_string(),
    }
}

fn planets(b: &mut Builder) {
    // is_majority_species = <species> (CIsMajoritySpeciesTrigger): the species with the most pops
    b.trigger("is_majority_species", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if !x.is(&this, "planet") {
            return Ok(false);
        }
        let Some(sc) = x.target(Some(e), ctx)? else { return Ok(false) };
        let sid = x.species_of(Some(&sc))?;
        sx.sync()?;
        let mut best: Option<f64> = None;
        let mut bv = -1.0;
        for (s, n) in x.planet_species_pops(&this)? {
            if n > bv || (n == bv && best.is_some_and(|b| s < b)) {
                best = Some(s);
                bv = n;
            }
        }
        Ok(best.is_some() && best == sid)
    });
    valued!(b, "nb_pop_exact_species", nb_pop_exact_species);
    // is_original_owner = <country> (CIsOriginalOwnerTrigger): the planet's `original_owner`
    b.trigger("is_original_owner", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if !x.is(&this, "planet") {
            return Ok(false);
        }
        let Some(sc) = x.target(Some(e), ctx)? else { return Ok(false) };
        if !x.is(&sc, "country") {
            return Ok(false);
        }
        let o = x.fnum(x.obj("planet", x.nid(&this)), "original_owner");
        Ok(o.is_some() && o == x.nid(&sc))
    });
    boolean!(b, "has_current_purge", PLANETS, |x, sc| {
        if !x.is(sc, "planet") {
            return Ok(Some(false));
        }
        let cid = x.planet_owner(x.nid(sc));
        for g in x.pop_groups(sc)? {
            if !x.fis(x.group(g), "killed", "yes") && being_purged(x, g, cid)? {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    });
    numeric!(b, "organic_pops_last_month_growth", PLANETS, |x, sc| growth(x, sc, false));
    numeric!(b, "artificial_pops_last_month_growth", PLANETS, |x, sc| growth(x, sc, true));
    // pop_ethics_divergence (CPopEthicsDivergenceTrigger @3b7c2f0 [V]): per pop group its size
    // less the pops of an ethic the owner holds (its regular or fanatic form too), over the sizes;
    // false with no pops
    numeric!(b, "pop_ethics_divergence", PLANETS, |x, sc| {
        let sc = sc.unwrap();
        if !x.is(sc, "planet") {
            return Ok(None);
        }
        let c = x.country(Some(sc))?;
        let mut own: Vec<String> = Vec::new();
        for eth in x.country_ethics(c) {
            own.push(regular(&eth));
            own.push(eth);
        }
        let (mut total, mut diverging) = (0.0, 0.0);
        for g in x.pop_groups(sc)? {
            let size = x.group_size(g);
            let mut matching = 0.0;
            for (eth, n) in x.group_ethics(g) {
                if own.contains(&eth) || own.contains(&regular(&eth)) {
                    matching += n;
                }
            }
            total += size;
            diverging += size - matching;
        }
        if total <= 0.0 {
            return Ok(None);
        }
        Ok(Some((diverging / total * 100000.0).floor() / 100000.0))
    });
}

/// nb_pop_exact_species = { species value } (CNbPopExactSpeciesTrigger)
fn nb_pop_exact_species(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    if !x.is(&this, "planet") || e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let sc = x.target(param(e, "species").map(|s| &**s), ctx)?;
    let sid = match &sc {
        Some(s) => x.species_of(Some(s))?,
        None => None,
    };
    let pv = param(e, "value");
    let Some(sid) = sid else { return Ok(Res::Bool(false)) };
    if pv.is_none() && !value_mode() {
        return Ok(Res::Bool(false));
    }
    sx.sync()?;
    let pops = |x: &Ex| -> R<f64> { Ok(x.planet_species_pops(&this)?.iter().find(|p| p.0 == sid).map_or(0.0, |p| p.1)) };
    if value_mode() {
        return Ok(Res::Num(pops(&x)?));
    }
    let n = pops(&x)?;
    let Some(pv) = pv else { return err("attempt to index field 'value' (a nil value)") };
    Ok(cmpx(&x, n, pv, ctx)?.into())
}

// ---------------------------------------------------------------------------------------------
// pop groups

/// former_<right>_type = <option> (CFormer...TypeTrigger): the pop group's species' rights
/// entry's former_<right> in its owner
fn former(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let (true, Some(v)) = (x.is(&this, "pop_group"), word(e)) else { return Ok(false) };
    let g = x.nid(&this).unwrap_or(f64::NAN);
    let Some(cid) = x.group_owner(g)? else { return Ok(false) };
    let entry = x.rights_entry(cid, x.group_species(g));
    Ok(entry.is_some() && x.fuv(entry, key).is(&v))
}

fn pops(b: &mut Builder) {
    // happiness (CHappinessTrigger): the pop group's `happiness`
    numeric!(b, "happiness", POPS, |x, sc| {
        let sc = sc.unwrap();
        if !x.is(sc, "pop_group") {
            return Ok(None);
        }
        Ok(x.fnum(x.group(x.nid(sc).unwrap_or(f64::NAN)), "happiness"))
    });
    // pop_has_happiness (CPopHasHappinessTrigger @3be3310 [V]): the game rule
    // species_has_happiness for its species, from its owner (none: no country)
    boolean!(b, "pop_has_happiness", POPS, |x, sc| {
        if !x.is(sc, "pop_group") {
            return Ok(None);
        }
        let g = x.nid(sc).unwrap_or(f64::NAN);
        let Some(sid) = x.group_species(g) else { return Ok(Some(false)) };
        Ok(Some(x.species_has_happiness(sid, x.group_owner(g)?)?))
    });
    // can_join_factions (CCanJoinFactionsTrigger @3bc7aa0 → CPopGroup::CanJoinFactions [V]): a
    // sapient species and the game rule pop_group_can_join_factions (this the pop group);
    // another scope: false (no inversion)
    b.trigger("can_join_factions", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let sc = x.this(ctx)?;
        if !x.is(&sc, "pop_group") {
            return Ok(false);
        }
        let sid = x.group_species(x.nid(&sc).unwrap_or(f64::NAN));
        let r = match sid {
            Some(s) => {
                x.archetype_of(s)? != "PRESAPIENT"
                    && x.rule("pop_group_can_join_factions", sx.scope_value(&Some(sc.clone())), sx.scope_value(&Some(Scope::NONE)))?
            }
            None => false,
        };
        Ok(r == yes(e))
    });
    // member_of_faction = <faction type> / <faction scope> / other (CMemberOfFactionTrigger
    // @3b9cb30 [V]): the pop group's `factions` hold one of that type, that faction, or any;
    // `= no` not applied (the result as it is)
    b.trigger("member_of_faction", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let (true, Some(text)) = (x.is(&this, "pop_group"), e.value.text()) else { return Ok(false) };
        let fs = x.list(x.group(x.nid(&this).unwrap_or(f64::NAN)), "factions");
        let v = unq(text);
        if x.def_block("common/pop_faction_types", Some(&v))?.is_some() {
            for f in &fs {
                if x.fuv(x.obj("pop_factions", lua_tonumber(f.as_bytes())), "type").is(&v) {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let (found, sc) = sx.eval_resolve(text, ctx, e)?;
        if found {
            let Some(sc) = sc.filter(|s| x.is(s, "pop_faction")) else { return Ok(false) };
            let id = x.nid(&sc);
            return Ok(id.is_some() && fs.iter().any(|f| lua_tonumber(f.as_bytes()) == id));
        }
        Ok(!fs.is_empty())
    });
    b.trigger("former_living_standard_type", |sx, e, ctx| former(sx, e, ctx, "former_living_standard"));
    b.trigger("former_migration_control_type", |sx, e, ctx| former(sx, e, ctx, "former_migration_control"));
    b.trigger("former_population_control_type", |sx, e, ctx| former(sx, e, ctx, "former_population_control"));
    b.trigger("former_purge_type", |sx, e, ctx| former(sx, e, ctx, "former_purge"));
    // last_changed_species_rights_type = <right> (a pop group's or leader's species, its owner's
    // entry's last_changed_value; none: none)
    b.trigger("last_changed_species_rights_type", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let sc = x.this(ctx)?;
        let (true, Some(want)) = (x.is(&sc, "pop_group") || x.is(&sc, "leader"), word(e)) else { return Ok(false) };
        let sid = x.species_of(Some(&sc))?;
        let id = x.nid(&sc);
        // (`pop_group and group_owner(id) or <the leader's country>`: a pop group without an owner
        // reads the leader of the same id)
        let mut cid = if x.is(&sc, "pop_group") { x.group_owner(id.unwrap_or(f64::NAN))? } else { None };
        if cid.is_none() {
            cid = x.fnum(x.leader(id), "country");
        }
        let entry = match (cid, sid) {
            (Some(c), Some(s)) => x.rights_entry(c, Some(s)),
            _ => None,
        };
        let v = match entry {
            Some(en) => x.fuv(Some(en), "last_changed_value").or("none"),
            None => Uv::Str("none".into()),
        };
        Ok(v.is(&want))
    });
    // has_migration_control = { type country } (CHasMigrationControlTrigger): the scope's
    // species' migration_control in the country (default: the pop group's owner)
    b.trigger("has_migration_control", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let Some(sid) = x.species_of(Some(&this))? else { return Ok(false) };
        let csc = match param(e, "country") {
            Some(p) => x.target(Some(p), ctx)?,
            None => None,
        };
        let mut cid = csc.as_ref().and_then(|c| x.id_if(c, "country"));
        if cid.is_none() {
            cid = x.country_of(Some(&this))?;
        }
        if cid.is_none() && x.is(&this, "pop_group") {
            cid = x.group_owner(x.nid(&this).unwrap_or(f64::NAN))?;
        }
        let Some(cid) = cid else { return Ok(false) };
        let entry = x.rights_entry(cid, Some(sid));
        let v = match entry {
            Some(en) => x.fuv(Some(en), "migration_control"),
            None => Uv::Nil,
        };
        let want = text_of(param(e, "type")).or_else(|| word(e)).unwrap_or_else(|| "yes".into());
        if want == "yes" || want == "no" {
            let prevented = v != Uv::Nil && !v.is("migration_control_no");
            return Ok(prevented == (want == "yes"));
        }
        Ok(v.is(&want))
    });
    // pop_maintenance_cost = { value resource } (CPopMaintenanceCostTrigger @3bd54d0 [V]): the
    // whole group's upkeep of the resource (its category's `upkeep` x size / POP_BULK_UNIT_SIZE)
    // [I: the economic unit's modifiers not taken]
    b.trigger("pop_maintenance_cost", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if !x.is(&this, "pop_group") || e.value.text().is_some() {
            return Ok(false);
        }
        let res = text_of(param(e, "resource"));
        let (Some(res), Some(pv)) = (res, param(e, "value")) else { return Ok(false) };
        let g = x.nid(&this).unwrap_or(f64::NAN);
        let cat = x.group_category(g);
        let b = x.def_block("common/pop_categories", cat.as_deref())?;
        let mut v = 0.0;
        if let Some(up) = dblock(dblock(b.as_deref(), "resources").map(|r| &**r), "upkeep") {
            v = dtext(Some(up), &res).and_then(|t| lua_tonumber(t.as_bytes())).unwrap_or(0.0);
        }
        v = v * x.group_size(g) / 100.0;
        cmpx(&x, v, pv, ctx)
    });
    valued!(b, "pop_amount_percentage", pop_amount_percentage);
    valued!(b, "pop_ethic_amount", |sx, e, ctx| pop_ethic(sx, e, ctx, true));
    valued!(b, "pop_ethic_percentage", |sx, e, ctx| pop_ethic(sx, e, ctx, false));
    // num_species (CNumSpeciesTrigger @3bc85c0 [V]): the base species of the scope's pops (a
    // country's: of every pop group, size 0 and pre-sapient too; a planet's: with pops there)
    numeric!(b, "num_species", &["planet", "country", "ship", "pop_faction", "colony"], |x, sc| {
        Ok(Some(x.scope_species(sc.unwrap(), true)?.len() as f64))
    });
    // num_ethics (CNumEthicsTrigger): a country's ethics; a pop group's
    numeric!(b, "num_ethics", &["country", "pop", "pop_group"], |x, sc| {
        let sc = sc.unwrap();
        if x.is(sc, "country") {
            return Ok(Some(x.country_ethics(x.obj("country", x.nid(sc))).len() as f64));
        }
        if x.is(sc, "pop_group") {
            let n = x.group_ethics(x.nid(sc).unwrap_or(f64::NAN)).iter().filter(|e| e.1 > 0.0).count();
            return Ok(Some(n as f64));
        }
        Ok(None)
    });
}

/// pop_amount_percentage = { percentage limit exclude } (CPopAmountPercentageTrigger): the
/// scope's pop groups' sizes passing limit over those not excluded
fn pop_amount_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    if e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let pct = param(e, "percentage");
    if pct.is_none() && !value_mode() {
        return Ok(Res::Bool(false));
    }
    sx.sync()?;
    let x = Ex::new(sx)?;
    let exclude = param(e, "exclude").and_then(|p| p.value.block());
    // (`#p.exclude.value > 0`: the block's length, bare tokens counted)
    let exclude = match exclude {
        Some(b) if sx.lh(&b.lua)?.raw_len() > 0 => Some(b),
        _ => None,
    };
    let limit = param(e, "limit");
    let this = x.this(ctx)?;
    let (mut total, mut hit) = (0.0, 0.0);
    for g in x.pop_groups(&this)? {
        let c2 = sx.push(ctx, Some(x.s("pop_group", g)?));
        let excluded = match exclude {
            Some(b) => sx.eval_trigger(b, &c2, &[])?,
            None => false,
        };
        if !excluded {
            let n = x.group_size(g);
            total += n;
            let pass = match limit {
                None => true,
                Some(l) => match &l.value {
                    Val::Text(_) => true,
                    Val::Block(b) => sx.eval_trigger(b, &c2, &[])?,
                },
            };
            if pass {
                hit += n;
            }
        }
    }
    // (no pops: the raw 0xffffffff, 42949.67295, and the comparison still made [V @3c332af])
    let v = if total > 0.0 { (hit / total * 100000.0).floor() / 100000.0 } else { 42949.67295 };
    if value_mode() {
        return Ok(Res::Num(v));
    }
    let Some(pct) = pct else { return err("attempt to index field 'percentage' (a nil value)") };
    Ok(cmpx(&x, v, pct, ctx)?.into())
}

/// pop_ethic_amount / pop_ethic_percentage = { amount|percentage ethic (= or !=) }: the pops of
/// the scope following (or not) the ethic; as a value: the amount / the share
fn pop_ethic(sx: &Sx, e: &Stmt, ctx: &Ctx, amount: bool) -> R<Res> {
    if e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let Some(ex) = param(e, "ethic") else { return Ok(Res::Bool(false)) };
    let Some(eth) = ex.value.text() else { return Ok(Res::Bool(false)) };
    sx.sync()?;
    let x = Ex::new(sx)?;
    let ethic = unq(eth);
    let negate = ex.op == Op::Ne;
    let this = x.this(ctx)?;
    let (mut hit, mut total) = (0.0, 0.0);
    for g in x.pop_groups(&this)? {
        for (name, n) in x.group_ethics(g) {
            total += n;
            if (name == ethic) != negate {
                hit += n;
            }
        }
    }
    if value_mode() {
        if amount {
            return Ok(Res::Num(hit));
        }
        return Ok(Res::Num(if total > 0.0 { hit / total } else { 0.0 }));
    }
    if let Some(a) = param(e, "amount") {
        return Ok(cmpx(&x, hit, a, ctx)?.into());
    }
    if let Some(p) = param(e, "percentage") {
        if total <= 0.0 {
            return Ok(Res::Bool(false));
        }
        return Ok(cmpx(&x, hit / total, p, ctx)?.into());
    }
    Ok(Res::Bool(false))
}

// ---------------------------------------------------------------------------------------------
// countries: the government, civics, policies, the council

fn civics(x: &Ex, c: Option<Block>) -> Vec<String> {
    x.list(x.gov(c), "civics").iter().map(|t| unq(t)).collect()
}

/// GOVERNMENT_CIVIC_POINTS_BASE + country_government_civic_points_add
fn civic_points(x: &Ex, sc: &Scope) -> R<f64> {
    let base = x.define_num("NGameplay", "GOVERNMENT_CIVIC_POINTS_BASE", 2.0)?;
    Ok(base + x.modifier("country", x.nid(sc).unwrap_or(f64::NAN), "country_government_civic_points_add")?.floor())
}

/// has_invalid_civic's `possible` test: [I: the requirement lists only]
fn requirement_ok(block: Option<&SBlock>, cfg: &[(&str, Vec<String>)]) -> bool {
    let Some(block) = block else { return true };
    let list_ok = |b: &SBlock, have: &Vec<String>| -> bool {
        let has = |v: &Val| v.text().is_some_and(|t| have.contains(&unq(t)));
        for x in &b.stmts {
            let k = &*x.key;
            if k == "value" {
                if !has(&x.value) {
                    return false;
                }
            } else if matches!(k, "OR" | "NOT" | "NOR" | "AND") {
                let (mut hit, mut n) = (0, 0);
                if let Some(inner) = x.value.block() {
                    for y in &inner.stmts {
                        if &*y.key == "value" {
                            n += 1;
                            if has(&y.value) {
                                hit += 1;
                            }
                        }
                    }
                }
                if k == "OR" && hit == 0 {
                    return false;
                }
                if (k == "NOT" || k == "NOR") && hit > 0 {
                    return false;
                }
                if k == "AND" && hit < n {
                    return false;
                }
            }
        }
        true
    };
    for x in &block.stmts {
        if let Some(inner) = x.value.block() {
            if let Some((_, have)) = cfg.iter().find(|(k, _)| *k == &*x.key) {
                if !list_ok(inner, have) {
                    return false;
                }
            }
        }
    }
    true
}

/// the policies: active_policies' entry of a group
fn policy_entry(x: &Ex, c: Block, group: &str) -> Option<Block> {
    x.blocks_of(x.field(Some(c), "active_policies")).into_iter().find(|&b| x.fuv(Some(b), "policy").is(group))
}

/// the council's agenda cost (its `agenda_cost` value, in country 0's scope: a Lua bug kept)
fn agenda_cost(x: &Ex, c: Block) -> R<Option<f64>> {
    let key = x.fuv(x.gov(Some(c)), "council_agenda");
    let Some(d) = x.def("common/council_agendas", key.str())? else { return Ok(None) };
    let Some(e) = d.block.stmts.iter().rev().find(|s| &*s.key == "agenda_cost") else { return Ok(None) };
    let ctx = x.new_ctx(x.country_value(Some(0.0))?, Lv::Nil, d.file.clone())?;
    Ok(x.value(e, &ctx).ok())
}

/// get_councilor_level's level: the first council position of that type with a leader
fn councilor_level(x: &Ex, c: Block, ctype: Option<&str>, cid: f64) -> R<Option<f64>> {
    for p in x.councils(Some(c)) {
        if x.fuv(Some(p), "type").eq_opt(ctype) {
            if let Some(l) = x.leader(x.fnum(Some(p), "leader")) {
                let lv = x.num(Some(l), "level") + x.num(Some(l), "bonus_skill_level");
                return Ok(Some(lv + trunc(x.modifier("country", cid, "councilor_skill_add")?)));
            }
        }
    }
    Ok(None)
}

fn sprawl(x: &Ex, sc: &Scope) -> Option<f64> {
    x.country_scope(sc).map(|c| x.num(Some(c), "empire_size"))
}

/// the admin cap (EMPIRE_SIZE_BASE + country_admin_cap_add) x max(0, 1 + country_admin_cap_mult)
fn admin_cap(x: &Ex, sc: &Scope) -> R<f64> {
    let id = x.nid(sc).unwrap_or(f64::NAN);
    let base = x.define_num("NGameplay", "EMPIRE_SIZE_BASE", 100.0)?;
    let add = x.modifier("country", id, "country_admin_cap_add")?;
    let mult = x.modifier("country", id, "country_admin_cap_mult")?;
    Ok((base + add) * (1.0 + mult).max(0.0))
}

/// the ethics' categories and category values of a country
fn category_values(x: &Ex, c: Option<Block>) -> R<Vec<(Uv, f64)>> {
    let mut out = Vec::new();
    for eth in x.country_ethics(c) {
        let b = x.def_block("common/ethics", Some(&eth))?;
        if b.is_none() {
            continue;
        }
        let cat = x.dval(b.as_deref(), "category");
        if cat != Uv::Nil {
            let v = dtext(b.as_deref(), "category_value").and_then(|t| lua_tonumber(t.as_bytes())).unwrap_or(0.0);
            out.push((cat, v));
        }
    }
    Ok(out)
}

fn countries(b: &mut Builder) {
    // civics_count (CCivicsCountTrigger): the government's civics
    numeric!(b, "civics_count", &["country"], |x, sc| Ok(x.country_scope(sc.unwrap()).map(|c| civics(x, Some(c)).len() as f64)));
    // has_total_civic_points (CHasTotalCivicPointsTrigger): GOVERNMENT_CIVIC_POINTS_BASE +
    // country_government_civic_points_add; has_unused_civic_points: that less the civics' costs
    numeric!(b, "has_total_civic_points", &["country"], |x, sc| {
        let sc = sc.unwrap();
        if x.country_scope(sc).is_none() {
            return Ok(None);
        }
        Ok(Some(civic_points(x, sc)?))
    });
    numeric!(b, "has_unused_civic_points", &["country"], |x, sc| {
        let sc = sc.unwrap();
        let Some(c) = x.country_scope(sc) else { return Ok(None) };
        Ok(Some(civic_points(x, sc)? - civics(x, Some(c)).len() as f64))
    });
    // has_civic_in_slot = { civic index } (CHasCivicInSlotTrigger): the civic at that index
    // (1-based [I])
    b.trigger("has_civic_in_slot", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(c) = x.country_scope(&x.this(ctx)?) else { return Ok(false) };
        if e.value.text().is_some() {
            return Ok(false);
        }
        let i = match param(e, "index") {
            Some(p) => Some(x.value(p, ctx)?),
            None => None,
        };
        let civ = text_of(param(e, "civic"));
        let (Some(i), Some(civ)) = (i, civ) else { return Ok(false) };
        let list = civics(&x, Some(c));
        Ok(i >= 1.0 && i.fract() == 0.0 && list.get(i as usize - 1) == Some(&civ))
    });
    // has_invalid_civic = <civic> (CHasInvalidCivicTrigger): the government has the civic and its
    // `possible` fails for the government (ethics, authority, other civics, origin) [I: the
    // requirement lists only]
    b.trigger("has_invalid_civic", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(c) = x.country_scope(&x.this(ctx)?) else { return Ok(false) };
        let Some(civ) = word(e) else { return Ok(false) };
        let list = civics(&x, Some(c));
        if !list.contains(&civ) {
            return Ok(false);
        }
        let one = |v: Uv| -> Vec<String> { v.or("").str().map(|s| vec![s.to_string()]).unwrap_or_default() };
        let g = x.gov(Some(c));
        let cfg: Vec<(&str, Vec<String>)> = vec![
            ("ethics", x.country_ethics(Some(c))),
            ("civics", list.iter().filter(|k| **k != civ).cloned().collect()),
            ("authority", one(x.fuv(g, "authority"))),
            ("origin", one(x.fuv(g, "origin"))),
            ("country_type", one(x.fuv(Some(c), "type"))),
        ];
        let b = x.def_block("common/governments/civics", Some(&civ))?;
        Ok(!requirement_ok(dblock(b.as_deref(), "possible").map(|b| &**b), &cfg))
    });
    // can_change_policy = <group> (CCanChangePolicyTrigger @3ba7fd0 → SPolicyData::CanBeChanged
    // [V]): the country's active_policies entry of the group (none: false); never changed (no
    // date): true; else POLICY_YEARS since and the group's `allow`; `= no` not applied
    b.trigger("can_change_policy", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let Some(c) = x.country_scope(&this) else { return Ok(false) };
        let Some(group) = word(e) else { return Ok(false) };
        let Some(b) = policy_entry(&x, c, &group) else { return Ok(false) };
        let d = x.fdays(Some(b), "date");
        let Some(d) = d.filter(|&d| d > 0.0) else { return Ok(true) };
        if x.now_days()? - d < x.define_num("NGameplay", "POLICY_YEARS", 10.0)? * 360.0 {
            return Ok(false);
        }
        let Some(gd) = x.def("common/policies", Some(&group))? else { return Ok(true) };
        let Some(allow) = dblock(Some(&gd.block), "allow") else { return Ok(true) };
        let cctx = x.new_ctx(sx.scope_value(&Some(this)), Lv::Nil, gd.file.clone())?;
        sx.eval_trigger(allow, &cctx, &[])
    });
    // can_set_policy = { policy option } (CCanSetPolicyTrigger @3ba8510 → CPolicyOption::
    // IsValidForCountry [V]): the option's potential and its `valid` block in the country's scope
    b.trigger("can_set_policy", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if x.country_scope(&this).is_none() || e.value.text().is_some() {
            return Ok(false);
        }
        let group = text_of(param(e, "policy"));
        let option = text_of(param(e, "option"));
        let gd = x.def("common/policies", group.as_deref())?;
        let (Some(gd), Some(option)) = (gd, option) else { return Ok(false) };
        let cctx = x.new_ctx(sx.scope_value(&Some(this)), Lv::Nil, gd.file.clone())?;
        for st in &gd.block.stmts {
            if &*st.key != "option" {
                continue;
            }
            let ob = st.value.block().map(|b| &**b);
            if !x.dval(ob, "name").is(&option) {
                continue;
            }
            for k in ["potential", "valid"] {
                if let Some(blk) = dblock(ob, k) {
                    if !sx.eval_trigger(blk, &cctx, &[])? {
                        return Ok(false);
                    }
                }
            }
            return Ok(true);
        }
        Ok(false)
    });
    // last_changed_policy = <group> (CLastChangedPolicyTrigger @3bab4f0 [V]): the group the
    // country changed last in this session (CCountry +0x2a98: not saved, so false after a load
    // until a policy changes; H.last_policy, which the policy effects set)
    b.trigger("last_changed_policy", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        if x.country_scope(&this).is_none() {
            return Ok(false);
        }
        let Some(want) = word(e) else { return Ok(false) };
        let lp = super::shared(sx, "last_policy")?;
        let Lv::Table(lp) = lp else { return err("attempt to index field 'last_policy' (a nil value)") };
        let (_, id) = sx.kind_id(&this)?;
        Ok(matches!(lp.get::<Lv>(id)?, Lv::String(s) if s.as_bytes() == want.as_bytes()))
    });
    // the council's agenda: council_agenda_progress (its progress), _percent (over its cost)
    numeric!(b, "council_agenda_progress", &["country"], |x, sc| {
        Ok(x.country_scope(sc.unwrap()).map(|c| x.num(x.gov(Some(c)), "council_agenda_progress")))
    });
    numeric!(b, "council_agenda_progress_percent", &["country"], |x, sc| {
        let Some(c) = x.country_scope(sc.unwrap()) else { return Ok(None) };
        let cost = agenda_cost(x, c)?;
        let Some(cost) = cost.filter(|&c| c > 0.0) else { return Ok(Some(0.0)) };
        Ok(Some(x.num(x.gov(Some(c)), "council_agenda_progress") / cost))
    });
    // has_agenda_selected = yes/any/no/none/<agenda> (CHasAgendaSelectedTrigger)
    b.trigger("has_agenda_selected", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(c) = x.country_scope(&x.this(ctx)?) else { return Ok(false) };
        let Some(v) = word(e) else { return Ok(false) };
        let a = x.fuv(x.gov(Some(c)), "council_agenda");
        let has = a != Uv::Nil && !a.is("") && !a.is("none");
        Ok(match v.as_str() {
            "yes" | "any" => has,
            "no" | "none" => !has,
            _ => a.is(&v),
        })
    });
    // council_legitimacy (CNumCouncilLegitimacy @3bfbc90 → CGovernment::CalcCouncilLegitimacy
    // [V]): the country's pop factions' support_percent x faction_approval summed (none: 0); no
    // government: false
    numeric!(b, "council_legitimacy", &["country"], |x, sc| {
        let sc = sc.unwrap();
        let Some(c) = x.country_scope(sc) else { return Ok(None) };
        if !matches!(x.gov_value(Some(c)), Some(W::Block(_))) {
            return Ok(None);
        }
        let me = x.nid(sc);
        let mut v = 0.0;
        for fid in x.w.all("pop_factions") {
            let f = x.obj("pop_factions", Some(fid as f64));
            if f.is_some() && x.fnum(f, "country") == me {
                v += x.num(f, "support_percent") * x.num(f, "faction_approval");
            }
        }
        Ok(Some(v))
    });
    // get_councilor_level = { type value } (CGetCouncilorLevel @3b776c0 [V]): the first council
    // position of that type with a leader: its level + bonus_skill_level + councilor_skill_add;
    // none: false
    b.trigger("get_councilor_level", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let Some(c) = x.country_scope(&this) else { return Ok(false) };
        if e.value.text().is_some() {
            return Ok(false);
        }
        let ctype = text_of(param(e, "type"));
        let Some(n) = councilor_level(&x, c, ctype.as_deref(), x.nid(&this).unwrap())? else { return Ok(false) };
        match param(e, "value") {
            Some(p) => cmpx(&x, n, p, ctx),
            None => Ok(true),
        }
    });
    b.value("get_councilor_level", |sx, ctx, e| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let Some(c) = x.country_scope(&this) else { return Ok(Some(0.0)) };
        let Some(t) = e else { return Ok(Some(0.0)) };
        let st = sx.stmt(t)?;
        if st.value.text().is_some() {
            return Ok(Some(0.0));
        }
        let ctype = text_of(param(&st, "type"));
        Ok(Some(councilor_level(&x, c, ctype.as_deref(), x.nid(&this).unwrap())?.unwrap_or(0.0)))
    });
    // is_ethic_represented_on_council = <ethic> (CIsEthicRepresentedOnCouncilTrigger): a
    // councillor (or the ruler) with that ethic
    b.trigger("is_ethic_represented_on_council", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let Some(c) = x.country_scope(&x.this(ctx)?) else { return Ok(false) };
        let Some(want) = word(e) else { return Ok(false) };
        for p in x.councils(Some(c)) {
            let l = x.leader(x.fnum(Some(p), "leader"));
            if l.is_some() && x.fuv(l, "ethic").is(&want) {
                return Ok(true);
            }
        }
        let r = x.leader(x.fnum(Some(c), "ruler"));
        Ok(r.is_some() && x.fuv(r, "ethic").is(&want))
    });
    // num_owned_leaders (CNumOwnedLeadersTrigger): owned leaders not of a class that can be an
    // envoy (the ruler counted)
    numeric!(b, "num_owned_leaders", &["country"], |x, sc| {
        let Some(c) = x.country_scope(sc.unwrap()) else { return Ok(None) };
        let mut n = 0.0;
        for id in x.owned_leaders(Some(c)) {
            let l = x.leader(Some(id));
            if l.is_none() {
                continue;
            }
            let class = x.fuv(l, "class");
            let cb = x.def_block("common/leader_classes", class.str())?;
            if !(cb.is_some() && dtext(cb.as_deref(), "can_be_envoy") == Some("yes")) {
                n += 1.0;
            }
        }
        Ok(Some(n))
    });
    // empire_sprawl (CEmpireSprawlTrigger, the same as empire_size); its cap fraction
    // (@3b959a0: size / cap, cap 0: 42949.67295) and the part over the cap (@3b955c0: size -
    // floor(cap), may be negative) [V]: the admin cap (EMPIRE_SIZE_BASE + country_admin_cap_add) x
    // max(0, 1 + country_admin_cap_mult), not rounded
    numeric!(b, "empire_sprawl", &["country"], |x, sc| Ok(sprawl(x, sc.unwrap())));
    numeric!(b, "empire_sprawl_cap_fraction", &["country"], |x, sc| {
        let sc = sc.unwrap();
        let Some(s) = sprawl(x, sc) else { return Ok(None) };
        let cap = admin_cap(x, sc)?;
        if cap == 0.0 {
            return Ok(Some(42949.67295));
        }
        Ok(Some(trunc(s / cap * 100000.0) / 100000.0))
    });
    numeric!(b, "empire_sprawl_over_cap", &["country"], |x, sc| {
        let sc = sc.unwrap();
        let Some(s) = sprawl(x, sc) else { return Ok(None) };
        Ok(Some(s - admin_cap(x, sc)?.floor()))
    });
    valued!(b, "opposing_ethics_divergence", opposing_ethics_divergence);
    // has_extorted_faction (CHasExtortedFactionTrigger): a pop faction of the country extorted
    boolean!(b, "has_extorted_faction", &["country"], |x, sc| {
        let me = x.nid(sc);
        for fid in x.w.all("pop_factions") {
            let f = x.obj("pop_factions", Some(fid as f64));
            if f.is_some() && me.is_some() && x.fnum(f, "country") == me && x.fis(f, "extorted", "yes") {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    });
    // has_faction_with_ethic = <ethic> (4.6; the ethics' country_attraction): a pop faction of
    // the country whose type's guiding_ethic is that ethic [I: the guiding ethic, not the
    // members']
    b.trigger("has_faction_with_ethic", |sx, e, ctx| {
        let x = Ex::new(sx)?;
        let this = x.this(ctx)?;
        let want = word(e);
        let (true, Some(want)) = (x.is(&this, "country"), want) else { return Ok(false) };
        let me = x.nid(&this);
        for fid in x.w.all("pop_factions") {
            let f = x.obj("pop_factions", Some(fid as f64));
            if f.is_some() && me.is_some() && x.fnum(f, "country") == me {
                let t = x.fuv(f, "type");
                let b = x.def_block("common/pop_faction_types", t.str())?;
                if b.is_some() && x.dval(b.as_deref(), "guiding_ethic").is(&want) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    });
    // faction_approval (CFactionApprovalTrigger): the pop faction's `approval`
    numeric!(b, "faction_approval", &["pop_faction"], |x, sc| Ok(x.fnum(x.obj("pop_factions", x.nid(sc.unwrap())), "approval")));
}

/// opposing_ethics_divergence = { steps who } (COpposingEthicsDivergenceTrigger @3ba9010 [V]):
/// the most category_value steps between one of `who`'s ethics and the scope country's ethic of
/// that category (category_value 0 fanatic A, 1 A, 3 B, 4 fanatic B; a category the scope country
/// has no ethic in counts as 0, not neutral)
fn opposing_ethics_divergence(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    let x = Ex::new(sx)?;
    let Some(c) = x.country_scope(&x.this(ctx)?) else { return Ok(Res::Bool(false)) };
    if e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let w = x.target(param(e, "who").map(|s| &**s), ctx)?;
    let o = w.as_ref().filter(|w| x.is(w, "country")).and_then(|w| x.obj("country", x.nid(w)));
    let steps_p = param(e, "steps");
    let Some(o) = o else { return Ok(Res::Bool(false)) };
    if steps_p.is_none() && !value_mode() {
        return Ok(Res::Bool(false));
    }
    let mine = category_values(&x, Some(c))?;
    let mut steps: f64 = 0.0;
    for (cat, v) in category_values(&x, Some(o))? {
        // (mine[cat]: the last of that category)
        let m = mine.iter().rev().find(|(k, _)| *k == cat).map_or(0.0, |(_, v)| *v);
        steps = steps.max((m - v).abs());
    }
    if value_mode() {
        return Ok(Res::Num(steps));
    }
    let Some(sp) = steps_p else { return err("attempt to index field 'steps' (a nil value)") };
    Ok(cmpx(&x, steps, sp, ctx)?.into())
}

// ---------------------------------------------------------------------------------------------
// the galaxy

/// `tonumber(field(world.meta.galaxy, k))`
fn gfield(x: &Ex, k: &str) -> R<Option<f64>> {
    let g = x.meta("galaxy")?;
    match &g {
        Lv::Other(_) => Ok(x.block_of(&g)?.and_then(|b| x.fnum(Some(b), k))),
        Lv::Table(_) => {
            let f: Function = x.lw()?.get("field")?;
            Ok(crate::script::core::tonumber(&f.call::<Lv>((g, k))?))
        }
        _ => Ok(None),
    }
}

fn country_type_has(x: &Ex, c: Block, key: &str) -> R<bool> {
    let t = x.fuv(Some(c), "type");
    let b = x.def_block("common/country_types", t.str())?;
    Ok(b.is_some() && dtext(b.as_deref(), key) == Some("yes"))
}

fn galaxy(b: &mut Builder) {
    // the game setup (the save's `galaxy`): num_empires (the AI empires asked for), fallen and
    // marauder empires, the fallen empires' strength scale
    numeric!(b, "num_ai_empires_setting", ANY, |x, _| gfield(x, "num_empires"));
    numeric!(b, "num_fallen_empires_setting", ANY, |x, _| gfield(x, "num_fallen_empires"));
    numeric!(b, "num_marauder_empires_to_spawn", ANY, |x, _| gfield(x, "num_marauder_empires"));
    numeric!(b, "fallen_empire_strength_scale", ANY, |x, _| gfield(x, "fallen_empire_strength_scale"));
    // num_empires (CNumEmpiresTrigger @3ba2bd0 [V]): the countries whose type is playable, dead
    // ones included; num_fallen_empires (@3ba2810 [V]): those whose type is a fallen_empire, the
    // ones passing game rule count_as_split_fallen_empire together counting as one
    numeric!(b, "num_empires", ANY, |x, _| {
        let mut n = 0.0;
        for (_, c) in x.w.objects("country") {
            if country_type_has(x, c, "playable")? {
                n += 1.0;
            }
        }
        Ok(Some(n))
    });
    numeric!(b, "num_fallen_empires", ANY, |x, _| {
        let (mut normal, mut split) = (0.0, 0.0);
        for (id, c) in x.w.objects("country") {
            if country_type_has(x, c, "fallen_empire")? {
                let this = x.country_value(Some(id as f64))?;
                let none = x.sx.scope_value(&Some(Scope::NONE));
                if x.rule("count_as_split_fallen_empire", this, none)? && x.def("common/game_rules", Some("count_as_split_fallen_empire"))?.is_some() {
                    split += 1.0;
                } else {
                    normal += 1.0;
                }
            }
        }
        Ok(Some(normal + if split > 0.0 { 1.0 } else { 0.0 }))
    });
    // is_years_since_council_establishment (@3c219d0 → CGalacticCommunity::
    // GetYearsSinceCouncilEstablishment [V]): the current year less the year of
    // galactic_community.council_established (calendar years); -1 when it is absent
    numeric!(b, "is_years_since_council_establishment", ANY, |x, _| {
        let gc = x.meta("galactic_community")?;
        let text = match &gc {
            Lv::Other(_) => x.block_of(&gc)?.and_then(|b| x.tostr(x.field(Some(b), "council_established"))),
            Lv::Table(_) => {
                let f: Function = x.lw()?.get("field")?;
                match f.call::<Lv>((gc.clone(), "council_established"))? {
                    Lv::String(s) => Some(s.to_string_lossy().to_string()),
                    Lv::Number(n) => Some(lua_tostring(n)),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(d) = text.and_then(|t| super::days_of(&t)) else { return Ok(Some(-1.0)) };
        Ok(Some((x.now_days()? / 360.0).floor() - (d / 360.0).floor()))
    });
    // name_list_category (a dlc_recommendation scope: the empire creator's) [I: no such object in
    // the simulation; false]
    b.trigger("name_list_category", |_, _, _| Ok(false));
    valued!(b, "timed_flag_days_left", timed_flag_days_left);
}

// ---------------------------------------------------------------------------------------------
// flags

/// timed_flag_days_left = { flag days } (CTimedFlagDaysLeftTrigger @3b4ac50 [V]): the timed
/// flag's days left (`name = { flag_date flag_days }`; a permanent flag -1); no flag: false.
/// `value` is read as well as `days`. (Lua's reading kept: an object without a `flags` block, or
/// no object, reads as a permanent flag: -1.)
fn timed_flag_days_left(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Res> {
    if e.value.text().is_some() {
        return Ok(Res::Bool(false));
    }
    let name = match param(e, "flag") {
        Some(p) => match p.value.text() {
            Some(t) => Some(sx.flag_name(t, ctx, Some(&p.lua))?),
            None => None,
        },
        None => None,
    };
    let cmp = param(e, "days").or_else(|| param(e, "value"));
    let Some(name) = name else { return Ok(Res::Bool(false)) };
    if cmp.is_none() && !value_mode() {
        return Ok(Res::Bool(false));
    }
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let o = if this.is_none() { None } else { x.lua_object(&this)? };
    let f = x.field(o, "flags");
    // (b: false when f is no block, nil when the block has no such flag)
    let left = match f {
        Some(W::Block(fb)) => match x.w.field(fb, &name) {
            None => return Ok(Res::Bool(false)),
            Some(W::Block(b)) => x.num(Some(b), "flag_days"),
            Some(_) => -1.0,
        },
        _ => -1.0,
    };
    if value_mode() {
        return Ok(Res::Num(left));
    }
    let Some(cmp) = cmp else { return err("attempt to index local 'cmp' (a nil value)") };
    Ok(cmpx(&x, left, cmp, ctx)?.into())
}

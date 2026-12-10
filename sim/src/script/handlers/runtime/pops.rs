//! Vanilla's keywords on pop groups, pop jobs and species, and the scopes' own types.

use mlua::{Table, Value};

use super::base::*;
use super::countries::planet_carrier;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;

/// `E.species_of and E.species_of(kind, id)`
pub fn species_of(sx: &Sx, t: &This) -> R<Value> {
    match sx.e_fn("species_of")? {
        Some(f) => {
            let (k, id) = sx.kind_id(&t.sc)?;
            f.call((k, id))
        }
        None => Ok(Value::Nil),
    }
}

fn obj(r: &Rt, kind: &str, id: Value) -> R<Value> {
    r.v("obj", (kind, id))
}

/// A pop group's `key = { category }`.
fn group_category(sx: &Sx, t: &This, r: &Rt) -> R<Value> {
    let g = obj(r, "pop_group", t.id(sx)?)?;
    if !truthy(&g) {
        return Ok(Value::Nil);
    }
    let k = field(sx, &g, "key")?;
    if !is_table(&k) {
        return Ok(Value::Nil);
    }
    field(sx, &k, "category")
}

fn group_size(sx: &Sx, t: &This, r: &Rt) -> R<f64> {
    if !t.is("pop_group") {
        return Ok(0.0);
    }
    let g = obj(r, "pop_group", t.id(sx)?)?;
    if !truthy(&g) {
        return Ok(0.0);
    }
    Ok(tonumber(&field(sx, &g, "size")?).unwrap_or(0.0))
}

/// pop_group_size <op> n (CPopGroupSizeTrigger 0x19b3340): `size`; another scope reads 0
fn pop_group_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let n = group_size(sx, &t, &r)?;
    Ok(e.op.compare(n, value(sx, e, ctx)?))
}

fn pop_group_size_value(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(Some(0.0)) };
    Ok(Some(group_size(sx, &t, &r)?))
}

/// pop_group_has_trait = <trait> (CPopGroupHasTrait 0x196b790): the group's species' traits
fn pop_group_has_trait(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("pop_group") {
        return Ok(false);
    }
    sx.sync()?;
    let sid = species_of(sx, &t)?;
    if !truthy(&sid) {
        return Ok(false);
    }
    Ok(has_str(&r.l("species_traits", sid)?, v))
}

/// is_robot_pop_group = yes/no (CIsRobotPopGroup 0x1994b30): the species class's archetype is
/// robotic
fn is_robot_pop_group(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let sid = species_of(sx, t)?;
    let class = match sx.e_fn("species_field")? {
        Some(f) if truthy(&sid) => f.call::<Value>((sid, "class"))?,
        _ => Value::Nil,
    };
    let defs = defs(r)?;
    let mut arch = Value::Nil;
    if matches!(class, Value::String(_)) {
        let cd = defs.get("common/species_classes", class)?;
        if truthy(&cd) {
            arch = defs.field(&index(&cd, "block")?, "archetype")?;
        }
    }
    if !truthy(&arch) {
        arch = lstr(sx, "BIOLOGICAL")?;
    }
    let ad = defs.get("common/species_archetypes", arch)?;
    Ok(!ad.is_nil() && is_str(&defs.field(&index(&ad, "block")?, "robotic")?, "yes"))
}

/// is_unemployed = yes/no (CIsUnemployed 0x1978380): the pop group's category (a pop job's job's
/// category) has is_unemployment_job
fn is_unemployed(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let defs = defs(&r)?;
    let cat = if t.is("pop_group") {
        group_category(sx, &t, &r)?
    } else if t.is("pop_job") {
        let jt = field(sx, &obj(&r, "pop_job", t.id(sx)?)?, "type")?;
        let jd = if truthy(&jt) { defs.get("common/pop_jobs", jt)? } else { Value::Nil };
        if truthy(&jd) {
            defs.field(&index(&jd, "block")?, "category")?
        } else {
            Value::Nil
        }
    } else {
        return Ok(!yes(e));
    };
    let cd = if matches!(cat, Value::String(_)) { defs.get("common/pop_categories", cat)? } else { Value::Nil };
    let is = !cd.is_nil() && is_str(&defs.field(&index(&cd, "block")?, "is_unemployment_job")?, "yes");
    Ok(is == yes(e))
}

/// is_exact_same_species = <target> (CIsSameSpeciesBase 0x194d510): the same species object
fn is_exact_same_species(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if sx.e_fn("species_of")?.is_none() {
        return Ok(false);
    }
    let t = this(sx, ctx)?;
    if t.none() {
        return Ok(false);
    }
    let Some(other) = target(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let a = species_of(sx, &t)?;
    let b = species_of(sx, &other)?;
    Ok(!a.is_nil() && same(&a, &b))
}

/// ideal_planet_class = <class | planet> (CIdealPlanetClass 0x195f6c0): the ideal class of the
/// species (a country's founder species, a pop group's) is it (a planet target: its class)
fn ideal_planet_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.among(&["country", "pop_group", "species"]) {
        return Ok(false);
    }
    sx.sync()?;
    let sid = species_of(sx, &t)?;
    let ideal = if truthy(&sid) { r.v("ideal_planet_class", sid)? } else { Value::Nil };
    if !truthy(&ideal) {
        return Ok(false);
    }
    let want = if truthy(&defs(&r)?.get("common/planet_classes", v)?) {
        lstr(sx, v)?
    } else {
        match target(sx, e, ctx)? {
            Some(p) if p.is("planet") => r.v("planet_field", (p.id(sx)?, "planet_class"))?,
            _ => return Ok(false),
        }
    };
    Ok(same(&ideal, &want))
}

/// is_ideal_planet_class = { who = <species holder> status = yes/no } (0x1968600, a planet): the
/// planet's class is the species' ideal class
fn is_ideal_planet_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let Some(who) = param(e, "who") else { return Ok(false) };
    let Some(name) = who.value.text() else { return Ok(false) };
    let Some(w) = resolve_some(sx, name, who, ctx)? else { return Ok(false) };
    let status = param(e, "status").is_none_or(|s| s.value.text() != Some("no"));
    sx.sync()?;
    let Some(planet) = planet_carrier(sx, &t, &r)? else { return Ok(false) };
    let sid = species_of(sx, &w)?;
    if !truthy(&sid) {
        return Ok(false);
    }
    let ideal = r.v("ideal_planet_class", sid)?;
    let is = !ideal.is_nil() && same(&ideal, &r.v("planet_field", (planet, "planet_class"))?);
    Ok(is == status)
}

/// is_scope_type = <scope type> (CIsScopeTypeTrigger 0x19b2630): the scope's EScopeType name
fn is_scope_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let sc = sx.this(ctx)?;
    let Some(v) = e.value.text() else { return Ok(false) };
    Ok(match sc {
        Some(s) if !s.is_none() => {
            let t = of(sx, &s);
            let name = match t.kind() {
                "system" => "galactic_object",
                "none" => "no_scope",
                k => k,
            };
            name == v
        }
        _ => v == "no_scope",
    })
}

fn object_field(sx: &Sx, t: &This, r: &Rt, kind: &str, key: &str) -> R<Value> {
    field(sx, &obj(r, kind, t.id(sx)?)?, key)
}

pub fn register(b: &mut Builder) {
    // is_pop_category = <category> (CIsPopCategory 0x1977e60, a pop group): `key = { category }`
    equals_field!(b, "is_pop_category", &["pop_group"], group_category);
    b.trigger("pop_group_size", pop_group_size);
    b.value("pop_group_size", pop_group_size_value);
    b.trigger("pop_group_has_trait", pop_group_has_trait);
    yes_no!(b, "is_robot_pop_group", &["pop_group"], is_robot_pop_group);
    b.trigger("is_unemployed", is_unemployed);
    // has_job_type = <job> (CHasJobType 0x1a1ecf0, a pop job): its `type`
    equals_field!(b, "has_job_type", &["pop_job"], |sx, t, r| object_field(sx, t, r, "pop_job", "type"));
    b.trigger("is_exact_same_species", is_exact_same_species);
    b.trigger("ideal_planet_class", ideal_planet_class);
    b.trigger("is_ideal_planet_class", is_ideal_planet_class);
    b.trigger("is_scope_type", is_scope_type);
    // army_type = <type> (CArmyTypeTrigger 0x1972320, an army): its `type`
    equals_field!(b, "army_type", &["army"], |sx, t, r| object_field(sx, t, r, "army", "type"));
    // is_ambient_object_type = <type> (0x19515a0, an ambient object): its `data`
    equals_field!(b, "is_ambient_object_type", &["ambient_object"], |sx, t, r| object_field(sx, t, r, "ambient_object", "data"));
    // is_storm_type = <type> (CIsStormType 0x19bbc40, a cosmic storm): its `type`
    equals_field!(b, "is_storm_type", &["cosmic_storm"], |sx, t, r| r.v("storm_type", t.id(sx)?));
}

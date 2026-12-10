//! `check_variable_arithmetic` and `switch`, buildings and deposits counted, envoys, the AI's
//! strategic data, districts, and the last links and lists.

use mlua::{Table, Value};

use super::base::*;
use super::planets::{carrier_of, colony_of};
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

/// check_variable_arithmetic = { which = <value> <op> = x ... value <op> y }
/// (CCheckVariableArithmeticTrigger 0x1969910): `which`, then the arithmetic in order (add,
/// subtract, multiply, divide, modulo, min, max; a division by 0 fails), compared with `value`
fn check_variable_arithmetic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(block) = e.value.block() else { return Ok(false) };
    let mut acc: Option<f64> = None;
    let mut cmp = None;
    for x in &block.stmts {
        match &*x.lk {
            "which" => acc = Some(value(sx, x, ctx)?),
            k @ ("add" | "subtract" | "multiply" | "divide" | "modulo" | "min" | "max") if acc.is_some() => {
                let v = value(sx, x, ctx)?;
                let a = acc.unwrap_or(0.0);
                acc = Some(match k {
                    "add" => a + v,
                    "subtract" => a - v,
                    "multiply" => a * v,
                    "divide" | "modulo" if v == 0.0 => return Ok(false),
                    "divide" => a / v,
                    "modulo" => a - (a / v).floor() * v,
                    // math.max / math.min
                    "min" => {
                        if v > a {
                            v
                        } else {
                            a
                        }
                    }
                    _ => {
                        if v < a {
                            v
                        } else {
                            a
                        }
                    }
                });
            }
            "value" => cmp = Some(x),
            _ => {}
        }
    }
    let (Some(acc), Some(cmp)) = (acc, cmp) else { return Ok(false) };
    Ok(cmp.op.compare(acc, value(sx, cmp, ctx)?))
}

/// switch = { trigger = <trigger> <case> = { ... } default = { ... } } as a trigger
/// (CSwitchTriggerBase<0>::ActualEvaluate 0x19f18b0): the first case for which `<trigger> =
/// <case>` holds selects its body, else the default; that body is evaluated (no default: true)
fn switch(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(block) = e.value.block() else { return Ok(false) };
    let mut key = None;
    let mut default = None;
    let mut cases = Vec::new();
    for x in &block.stmts {
        match &*x.lk {
            "trigger" => key = x.value.text(),
            "default" => default = Some(x),
            _ if x.value.text().is_none() => cases.push(x),
            _ => {}
        }
    }
    let Some(key) = key else { return Ok(false) };
    let lua = sx.lua()?;
    for c in cases {
        // `{ key = { text = <trigger> }, op = "=", value = { text = <case> }, line = c.line }`
        let stmt = lua.create_table()?;
        let k = lua.create_table()?;
        k.raw_set("text", key)?;
        stmt.raw_set("key", k)?;
        stmt.raw_set("op", "=")?;
        let v = lua.create_table()?;
        v.raw_set("text", &*c.key)?;
        stmt.raw_set("value", v)?;
        stmt.raw_set("line", sx.lh(&c.lua)?.raw_get::<Value>("line")?)?;
        if truthy(&m_fn(sx, "trigger1")?.call::<Value>((stmt, sx.twin(ctx)?))?) {
            let Some(body) = c.value.block() else { return Ok(true) };
            return block_trigger(sx, body, ctx);
        }
    }
    match default.and_then(|d| d.value.block()) {
        Some(body) => block_trigger(sx, body, ctx),
        None => Ok(true),
    }
}

/// is_site_completed = yes/no (CIsArchaeologicalSiteFinishedTrigger 0x1a10c00, an archaeological
/// site): its stage index (`index`) reached its type's number of stages (`stage` blocks of
/// common/archaeological_site_types)
fn is_site_completed(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let s = r.v("obj", ("archaeological_site", t.id(sx)?))?;
    if !truthy(&s) {
        return Ok(false);
    }
    let ty = field(sx, &s, "type")?;
    if !truthy(&ty) {
        return Ok(false);
    }
    let d = defs(r)?.get("common/archaeological_site_types", ty)?;
    if !truthy(&d) {
        return Ok(false);
    }
    let mut n = 0.0;
    for (key, v) in statements(&index(&d, "block")?)? {
        if key == "stage" && index(&v, "text")?.is_nil() {
            n += 1.0;
        }
    }
    Ok(tonumber(&field(sx, &s, "index")?).unwrap_or(0.0) >= n)
}

/// A building's definition has the category.
fn building_in(defs: &Defs, building: Value, category: &str) -> R<bool> {
    let d = defs.get("common/buildings", building)?;
    Ok(truthy(&d) && is_str(&defs.field(&index(&d, "block")?, "category")?, category))
}

struct Buildings<'a> {
    kind: &'a str,
    in_construction: &'a str,
    disabled: &'a str,
    category: Option<&'a str>,
    owner_type: &'a str,
    limit: Option<&'a crate::script::tree::Block>,
}

impl Buildings<'_> {
    fn count(&self, sx: &Sx, r: &Rt, col: &Value, ctx: &Ctx) -> R<f64> {
        if let Some(limit) = self.limit {
            if !block_trigger(sx, limit, ctx)? {
                return Ok(0.0);
            }
        }
        if self.owner_type != "normal" {
            return Ok(0.0);
        }
        let mut n = 0.0;
        if self.kind == "any" {
            for b in r.l("colony_zone_buildings", col.clone())? {
                let bt = r.v("building_field", (b, "type"))?;
                let counts = match self.category {
                    None => true,
                    Some(category) => truthy(&bt) && building_in(&defs(r)?, bt, category)?,
                };
                if counts {
                    n += 1.0;
                }
            }
            return Ok(n);
        }
        if self.in_construction != "yes" {
            for b in r.l("colony_buildings", col.clone())? {
                if is_str(&r.v("building_field", (b.clone(), "type"))?, self.kind) {
                    let off = is_str(&r.v("building_field", (b, "disabled"))?, "yes");
                    if self.disabled == "any" || off == (self.disabled == "yes") {
                        n += 1.0;
                    }
                }
            }
        }
        if self.in_construction != "no" {
            let (_, planet) = r.v2("carrier_of", ("colony", col.clone()))?;
            let Value::Table(queue) = r.v("construction_items", ())? else { return err("bad argument #1 to 'pairs' (table expected)") };
            for pair in queue.pairs::<Value, Value>() {
                let (_, it) = pair?;
                let qb = field(sx, &it, "buildable_planet_building")?;
                if is_table(&qb) && is_str(&field(sx, &qb, "building")?, self.kind) && tonumber(&field(sx, &qb, "planet")?) == tonumber(&planet) {
                    n += 1.0;
                }
            }
        }
        Ok(n)
    }
}

/// The colonies of a country (`owned_planets`) or a system.
fn colonies_of(sx: &Sx, r: &Rt, t: &This) -> R<Vec<Value>> {
    let mut cols = Vec::new();
    if t.is("country") {
        for c in world_list(sx, r.v("country_field", (t.id(sx)?, "owned_planets"))?)? {
            if let Some(c) = tonumber(&c) {
                cols.push(Value::Number(c));
            }
        }
    } else {
        for pid in system_planets(sx, t)? {
            let c = r.v("colony_of", ("planet", pid))?;
            if truthy(&c) {
                cols.push(c);
            }
        }
    }
    Ok(cols)
}

/// `E.system_planets and E.system_planets(sc.id) or {}`
fn system_planets(sx: &Sx, t: &This) -> R<Vec<Value>> {
    match sx.e_fn("system_planets")? {
        Some(f) => items(&f.call::<Value>(t.id(sx)?)?),
        None => Ok(Vec::new()),
    }
}

/// num_buildings = { type = <building | any> category = c value <op> n owner_type = x
/// in_construction = yes/no/any disabled = yes/no/any limit = { } } (CNumBuildingsTrigger
/// 0x196dbf0): the buildings of the type in the colony (its owner's: buildings_cache; disabled
/// ones as asked; in construction: the queued planet buildings of the type), with `any` the
/// buildings of its districts' zones (of the category); a country: over its colonies (limit in
/// each); a system: over its colonies. owner_type other than normal (holdings, branch offices) and
/// queued buildings of other owners are not counted [I]
fn num_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let Some(val) = param(e, "value") else { return Ok(false) };
    let q = Buildings {
        kind: param_text(e, "type").unwrap_or("any"),
        in_construction: param_text(e, "in_construction").unwrap_or("no"),
        disabled: param_text(e, "disabled").unwrap_or("any"),
        category: param_text(e, "category").filter(|c| *c != "any"),
        owner_type: param_text(e, "owner_type").unwrap_or("normal"),
        limit: param(e, "limit").and_then(|l| l.value.block()).map(|b| &**b),
    };
    sx.sync()?;
    if let (false, Some(category)) = (q.kind == "any", q.category) {
        if !building_in(&defs(&r)?, lstr(sx, q.kind)?, category)? {
            return Ok(val.op.compare(0.0, value(sx, val, ctx)?));
        }
    }
    let mut n = 0.0;
    let col = colony_of(sx, &t, &r)?;
    if truthy(&col) {
        n = q.count(sx, &r, &col, ctx)?;
    } else if t.is("country") || t.is("system") {
        for c in colonies_of(sx, &r, &t)? {
            if truthy(&c) && r.b("obj", ("colony", c.clone()))? {
                let (kind, pid) = r.v2("carrier_of", ("colony", c.clone()))?;
                let sc = match &kind {
                    Value::String(k) => scope(sx, &k.to_string_lossy(), &pid)?,
                    _ => Scope::NONE,
                };
                n += q.count(sx, &r, &c, &sx.push(ctx, Some(sc)))?;
            }
        }
    } else {
        return Ok(false);
    }
    Ok(val.op.compare(n, value(sx, val, ctx)?))
}

/// sector_capital (a sector's local capital: its colony, given as its planet, the simulation's
/// scope for a colony [I])
fn sector_capital(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = link_this(sx, sc)?;
    if !t.is("sector") {
        return Ok(None);
    }
    sx.sync()?;
    let s = r.v("obj", ("sector", t.id(sx)?))?;
    if !truthy(&s) {
        return Ok(None);
    }
    let col = r.v("ref", field(sx, &s, "local_capital")?)?;
    if !truthy(&col) {
        return Ok(None);
    }
    match r.v2("carrier_of", ("colony", col))? {
        (Value::String(kind), id) => Ok(Some(scope(sx, &kind.to_string_lossy(), &id)?)),
        _ => Ok(None),
    }
}

fn link_this(sx: &Sx, sc: Option<&Scope>) -> R<This> {
    match sc {
        Some(s) => Ok(of(sx, s)),
        None => err("attempt to index local 'cur' (a nil value)"),
    }
}

/// ship (a starbase's station; a colony's or planet's carrier when it is a ship)
fn ship(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = link_this(sx, sc)?;
    if t.none() {
        return Ok(None);
    }
    if t.is("ship") {
        return Ok(Some(t.sc));
    }
    sx.sync()?;
    if t.is("starbase") {
        let st = r.v("ref", r.v("starbase_field", (t.id(sx)?, "station"))?)?;
        if truthy(&st) && r.b("obj", ("ship", st.clone()))? {
            return Ok(Some(scope(sx, "ship", &st)?));
        }
        return Ok(None);
    }
    if t.is("colony") {
        let (kind, id) = r.v2("carrier_of", ("colony", t.id(sx)?))?;
        if is_str(&kind, "ship") {
            return Ok(Some(scope(sx, "ship", &id)?));
        }
    }
    Ok(None)
}

/// num_modifiers <op> n (CNumModifiersTrigger 0x1962520, a planet or colony): the planet's timed
/// modifiers (`timed_modifier = { items = { } }`; its static planet_modifier entries are not
/// counted); a ship: false
fn num_modifiers(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let (kind, id) = carrier_of(sx, t, r)?;
    if !is_str(&kind, "planet") {
        return Ok(None);
    }
    let tm = r.v("planet_field", (id, "timed_modifier"))?;
    let list = if is_table(&tm) { field(sx, &tm, "items")? } else { Value::Nil };
    let list = if is_table(&list) { list } else { Value::Nil };
    Ok(Some(items(&call(sx, "engine.world", "blocks", list)?)?.len() as f64))
}

/// count_deposits = { type = <deposit> category = <category> count <op> n } (CCountDepositsTrigger
/// 0x1993950, a planet, ship or colony): the carrier's deposits matching the filters given
fn count_deposits(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let dtype = param_text(e, "type");
    let category = param_text(e, "category");
    let Some(cnt) = param(e, "count") else { return Ok(false) };
    if let Some(d) = dtype {
        if !truthy(&defs(&r)?.get("common/deposits", d)?) {
            return Ok(false);
        }
    }
    if let Some(c) = category {
        if !truthy(&defs(&r)?.get("common/deposit_categories", c)?) {
            return Ok(false);
        }
    }
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(false);
    }
    let mut n = 0.0;
    for d in r.l("carrier_deposits", (kind, id))? {
        let ty = r.v("deposit_type", d)?;
        if dtype.is_some_and(|want| !is_str(&ty, want)) {
            continue;
        }
        if let Some(c) = category {
            if !is_str(&r.v("deposit_type_field", (ty, "category"))?, c) {
                continue;
            }
        }
        n += 1.0;
    }
    Ok(cnt.op.compare(n, value(sx, cnt, ctx)?))
}

/// star (token 10778): the star of a system, or of the system a planet, ship, fleet, starbase,
/// megastructure or ambient object is in (GetStarPlanetObject: its first planet of a star class)
fn star(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = link_this(sx, sc)?;
    if t.none() || !t.among(&["system", "planet", "ship", "fleet", "starbase", "megastructure", "ambient_object"]) {
        return Ok(None);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let sid = r.v("system_of", (k, id))?;
    if !truthy(&sid) {
        return Ok(None);
    }
    let p = r.v("star_planet", sid)?;
    Ok(if truthy(&p) { Some(scope(sx, "planet", &p)?) } else { None })
}

/// is_homeworld = yes/no (CIsHomeworld 0x1957e00, a planet, ship or colony): the carrier is the
/// home (`home_planet = { type reference }`, CSpecies +0x28) of its owner's founder species; no
/// carrier: `= no` holds
fn is_homeworld(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(!yes(e));
    }
    // `kind == "planet" and r.planet_owner(id) or r.fleet_owner(r.ship_fleet(id))`
    let mut owner = if is_str(&kind, "planet") { r.v("planet_owner", id.clone())? } else { Value::Nil };
    if !truthy(&owner) {
        let fleet = r.v("ship_fleet", id.clone())?;
        owner = r.v("fleet_owner", fleet)?;
    }
    let mut is = false;
    if truthy(&owner) {
        let sp = r.v("ref", r.v("country_field", (owner, "founder_species_ref"))?)?;
        if truthy(&sp) {
            let so = r.v("obj", ("species", sp))?;
            if truthy(&so) {
                let home = field(sx, &so, "home_planet")?;
                is = is_table(&home) && same(&field(sx, &home, "type")?, &kind) && tonumber(&field(sx, &home, "reference")?) == tonumber(&id);
            }
        }
    }
    Ok(is == yes(e))
}

/// system_planet_colony (a system): its planets that are colonies (CGalacticObject _PlanetColonies
/// +0x4a8, a cache the save does not hold whole: rebuilt from the planets with a colony, in the
/// system's planet order [I: the cache's order])
fn system_planet_colony(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let t = link_this(sx, sc)?;
    if !t.is("system") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let mut out = Vec::new();
    for pid in system_planets(sx, &t)? {
        if r.b("colony_of", ("planet", pid.clone()))? {
            out.push(scope(sx, "planet", &pid)?);
        }
    }
    Ok(out)
}

/// envoy (COwnedEnvoyListBuilder 0x18144d0): a country's leaders whose class has can_be_envoy
fn envoy(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let t = link_this(sx, sc)?;
    if !t.is("country") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let leaders = match sx.e_fn("leaders")? {
        Some(f) => items(&f.call::<Value>(t.id(sx)?)?)?,
        None => Vec::new(),
    };
    let mut out = Vec::new();
    for l in leaders {
        let class = r.v("leader_field", (l.clone(), "class"))?;
        if !truthy(&class) {
            continue;
        }
        let defs = defs(&r)?;
        let d = defs.get("common/leader_classes", class)?;
        if truthy(&d) && is_str(&defs.field(&index(&d, "block")?, "can_be_envoy")?, "yes") {
            out.push(scope(sx, "leader", &l)?);
        }
    }
    Ok(out)
}

/// system_ambient_object (a system's `ambient_object`)
fn system_ambient_object(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let t = link_this(sx, sc)?;
    if !t.is("system") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let mut out = Vec::new();
    for a in r.l("system_list", (t.id(sx)?, "ambient_object"))? {
        if r.b("obj", ("ambient_object", a.clone()))? {
            out.push(scope(sx, "ambient_object", &a)?);
        }
    }
    Ok(out)
}

/// has_envoy_task = { task = <assignment> target = <country> } (CHasEnvoyTaskTrigger 0x1989020, a
/// leader): its location's assignment (CLeaderLocation +0x4, `location = { assignment }`) is the
/// task; with a target, the location's country (`id`) is it [I: the target branch read in part]
fn has_envoy_task(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("leader") || e.value.text().is_some() {
        return Ok(false);
    }
    let Some(task) = param_text(e, "task") else { return Ok(false) };
    sx.sync()?;
    let loc = r.v("leader_field", (t.id(sx)?, "location"))?;
    if !is_table(&loc) || !is_str(&field(sx, &loc, "assignment")?, task) {
        return Ok(false);
    }
    if let Some(p) = param(e, "target") {
        if let Some(name) = p.value.text() {
            let (found, sc) = sx.eval_resolve(name, ctx, p)?;
            let Some(sc) = sc.filter(|_| found) else { return Ok(false) };
            let to = of(sx, &sc);
            if !to.is("country") {
                return Ok(false);
            }
            return Ok(tonumber(&field(sx, &loc, "id")?) == tonumber(&to.id(sx)?));
        }
    }
    Ok(true)
}

/// Whether engine.ai.strategy builds the list (CAIStrategicBase::GetStrategy 0x1af290 on CCountry
/// +0x1b28: the country's `ai = { strategy }` lists, built monthly). A list it does not build yet
/// is the save's, stale after the first month: its trigger is left unanswered (a miss) until the
/// list is ported (strategy.PORTED). List 1 (COLONIZE) is answered as the world holds it (the
/// save's, kept by engine.ai.strategy until CreateColonizeData's AddColonyData is ported): the AI
/// budget's colonies entries read it (ai_colonize_plans; docs/ai_fleets.md section 3);
/// STELLAR_AI_LIST1=off leaves it a miss
fn strategy_ported(sx: &Sx, list: i64) -> R<bool> {
    let strategy = sx.module("engine.ai.strategy");
    if list == 1 && std::env::var("STELLAR_AI_LIST1").as_deref() != Ok("off") {
        return Ok(true);
    }
    let Ok(strategy) = strategy else { return Ok(false) };
    match strategy.get::<Value>("PORTED")? {
        Value::Table(p) => Ok(matches!(p.get::<Value>(list)?, Value::Boolean(true))),
        _ => Ok(false),
    }
}

/// ai_colonize_plans <op> n (CAIColonizePlans 0x19af8b0): the COLONIZE (1) entries
fn colonize_plans(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    super::countries::opt_num(&r.v("ai_strategy_count", (t.id(sx)?, 1))?)
}

fn ai_colonize_plans(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if !strategy_ported(sx, 1)? {
        sx.miss("trigger", "ai_colonize_plans", ctx, Some(&e.lua))?;
        return Ok(false);
    }
    num_trigger(sx, e, ctx, &["country"], colonize_plans)
}

fn ai_colonize_plans_value(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    if !strategy_ported(sx, 1)? {
        return Ok(None);
    }
    num_value(sx, ctx, &["country"], colonize_plans)
}

/// has_ai_expansion_plan = yes/no (CAIHasExpansionPlans 0x19aff20): an EXPAND_BORDERS (19) entry
fn has_ai_expansion_plan(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    if !strategy_ported(sx, 19)? {
        sx.miss("trigger", "has_ai_expansion_plan", ctx, Some(&e.lua))?;
        return Ok(false);
    }
    sx.sync()?;
    let n = crate::script::core::num(&r.v("ai_strategy_count", (t.id(sx)?, 19))?)?;
    Ok((n > 0.0) == yes(e))
}

/// districts: CColonyCarrier::CalcMaxDistricts (0xccc980) as engine.ai.economy.slots ports it
/// (planet size, the defines, the country's and colony's max-district modifiers): (info, slots)
fn district_info(sx: &Sx, t: &This, r: &Rt) -> R<Option<(Table, Table)>> {
    let col = colony_of(sx, t, r)?;
    if !truthy(&col) {
        return Ok(None);
    }
    let (kind, planet) = r.v2("carrier_of", ("colony", col.clone()))?;
    if !is_str(&kind, "planet") {
        return Ok(None);
    }
    let Ok(slots) = sx.module("engine.ai.economy.slots") else { return Ok(None) };
    let arg = sx.lua()?.create_table()?;
    arg.raw_set("colony", col)?;
    arg.raw_set("planet", planet.clone())?;
    arg.raw_set("owner", r.v("planet_owner", planet)?)?;
    let info: Value = slots.get::<mlua::Function>("colony")?.call(arg)?;
    match info {
        Value::Table(info) => Ok(Some((info, slots))),
        _ => Ok(None),
    }
}

fn max_districts(slots: &Table, info: &Table) -> R<f64> {
    crate::script::core::num(&slots.get::<mlua::Function>("max_districts")?.call::<Value>(info)?)
}

/// free_district_slots <op> n (CFreeDistrictSlotsTrigger 0x197cc10): the max districts minus the
/// levels of the colony's districts (not the queued ones); no colony: 0
fn free_district_slots(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let Some((info, slots)) = district_info(sx, t, r)? else { return Ok(Some(0.0)) };
    let mut built = 0.0;
    for d in items(&info.get::<Value>("list")?)? {
        built += crate::script::core::num(&index(&d, "level")?)?;
    }
    Ok(Some(max_districts(&slots, &info)? - built))
}

/// num_free_districts = { type = <district | any> value <op> n } (CNumFreeDistrictsTrigger
/// 0x196f590): free = the max districts minus the levels with the queued ones; any: free; a capped
/// type: min(free, its cap minus its levels and queued); an uncapped type already there: free; one
/// not there yet: free when its potential and allow hold, else 0; no colony: false
fn num_free_districts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let dtype = param_text(e, "type").unwrap_or("any");
    let Some(val) = param(e, "value") else { return Ok(false) };
    sx.sync()?;
    let Some((info, slots)) = district_info(sx, &t, &r)? else { return Ok(false) };
    let free = max_districts(&slots, &info)? - crate::script::core::num(&info.get::<Value>("levels")?)?;
    let mut n = free;
    if dtype != "any" {
        let defs = defs(&r)?;
        let d = defs.get("common/districts", dtype)?;
        if !truthy(&d) {
            return Ok(false);
        }
        let there = index(&info.get::<Value>("districts")?, dtype)?;
        let level = if truthy(&there) { tonumber(&index(&there, "level")?).unwrap_or(0.0) } else { 0.0 };
        let queued = tonumber(&index(&info.get::<Value>("queued")?, dtype)?).unwrap_or(0.0);
        let have = level + queued;
        let cap: Value = slots.get::<mlua::Function>("district_cap")?.call((info.clone(), d.clone(), dtype))?;
        if truthy(&cap) {
            let left = crate::script::core::num(&cap)? - have;
            // math.min(free, cap - have)
            n = if left < free { left } else { free };
        } else if have == 0.0 {
            let dctx: Value = slots.get::<mlua::Function>("ctx")?.call((info.clone(), index(&d, "file")?))?;
            let x: Value = slots.get::<mlua::Function>("expanded")?.call(d)?;
            let holds: mlua::Function = slots.get("holds")?;
            let ok = |key: &str| -> R<bool> { Ok(truthy(&holds.call::<Value>((defs.field(&x, key)?, dctx.clone()))?)) };
            if !(ok("potential")? && ok("allow")?) {
                n = 0.0;
            }
        }
    }
    Ok(val.op.compare(n, value(sx, val, ctx)?))
}

/// has_strategic_resource = yes / no / <resource> (CHasStrategicResourceTrigger 0x1954570, a
/// planet or ship carrier): yes/no, a deposit of the carrier has resources (no carrier: `= no`
/// holds); a resource, a deposit produces it. The deposits' resource tables are read as written,
/// their produce triggers not evaluated [I] (as has_deposit = yes/no)
fn has_strategic_resource(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(v == "no");
    }
    for d in r.l("carrier_deposits", (kind, id))? {
        let ty = r.v("deposit_type", d)?;
        if v == "yes" || v == "no" {
            if r.b("deposit_has_resources", ty)? {
                return Ok(v == "yes");
            }
        } else if r.b("deposit_produces", (ty, v))? {
            return Ok(true);
        }
    }
    Ok(v == "no")
}

pub fn register(b: &mut Builder) {
    b.trigger("check_variable_arithmetic", check_variable_arithmetic);
    b.trigger("switch", switch);
    yes_no!(b, "is_site_completed", &["archaeological_site"], is_site_completed);
    b.trigger("num_buildings", num_buildings);
    b.link("sector_capital", sector_capital);
    b.link("ship", ship);
    numeric!(b, "num_modifiers", &["planet", "colony"], num_modifiers);
    b.trigger("count_deposits", count_deposits);
    b.link("star", star);
    b.trigger("is_homeworld", is_homeworld);
    b.list("system_planet_colony", system_planet_colony);
    b.list("envoy", envoy);
    b.list("system_ambient_object", system_ambient_object);
    b.trigger("has_envoy_task", has_envoy_task);
    b.trigger("ai_colonize_plans", ai_colonize_plans);
    b.value("ai_colonize_plans", ai_colonize_plans_value);
    b.trigger("has_ai_expansion_plan", has_ai_expansion_plan);
    numeric!(b, "free_district_slots", &["planet", "ship", "colony"], free_district_slots);
    b.trigger("num_free_districts", num_free_districts);
    b.trigger("has_strategic_resource", has_strategic_resource);
}

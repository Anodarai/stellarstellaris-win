//! Any scope, ships and fleets, cosmic storms, megastructures, starbases, systems.

use mlua::Value;

use super::base::*;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::{Op, Stmt};

/// is_scope_valid = yes/no (CIsScopeValidTrigger 0x1990b20): the scope object is valid (exists)
fn is_scope_valid(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let sc = sx.this(ctx)?;
    let r = rt(sx)?;
    let mut valid: Value = Value::Boolean(matches!(&sc, Some(s) if !s.is_none()));
    if let (Value::Boolean(true), Some(r), Some(s)) = (&valid, &r, &sc) {
        let t = of(sx, s);
        sx.sync()?;
        let (k, id) = sx.kind_id(&t.sc)?;
        valid = r.v("exists", (k, id))?;
    }
    Ok(is_bool(&valid, yes(e)))
}

/// is_space_fauna = yes/no (CIsSpaceFaunaTrigger 0x1a207c0): the ship size has
/// is_space_fauna_ship (EShipSizeSettingsType IsSpaceFaunaShip, bit 14 of CShipSize +0xc8): a
/// ship's (its design's growth stage), a fleet's first ship's; false for a fleet without ships or
/// another scope
fn is_space_fauna(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if t.none() {
        return Ok(false);
    }
    sx.sync()?;
    let ship = if t.is("ship") {
        t.id(sx)?
    } else if t.is("fleet") {
        r.l("fleet_ships", t.id(sx)?)?.into_iter().next().unwrap_or(Value::Nil)
    } else {
        Value::Nil
    };
    if !truthy(&ship) {
        return Ok(false);
    }
    let size = r.v("ship_size_of", ship)?;
    if !truthy(&size) {
        return Ok(false);
    }
    Ok(is_bool(&r.v("ship_size_flag", (size, "is_space_fauna_ship"))?, yes(e)))
}

/// has_megastructure = <type> (CHasMegaStructureTrigger 0x19a56a0): a megastructure of the type
/// among a country's own (`owned_megastructures`) or a system's (`megastructures`); false for
/// another scope
fn has_megastructure(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if t.none() {
        return Ok(false);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    for mid in r.l("megastructures_of", (k, id))? {
        if is_str(&r.v("megastructure_type", mid)?, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// has_crisis_level = <level> (CHasCrisisLevelTrigger 0x1a1c790): a crisis level the country
/// unlocked
fn has_crisis_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    Ok(has_str(&r.l("crisis_levels", t.id(sx)?)?, v))
}

/// has_starbase_size <op> <ship size> (CHasStarbaseSizeCompareTrigger 0x19c28f0, a starbase): the
/// starbase's level against the first level whose ship_size is the size, ordered by next_level:
/// `=` the same level; `>=` / `<=` the same, or after / before it on the chain; `>` after it; `<`
/// (and any other operator) before it. An invalid starbase or level: false.
fn has_starbase_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("starbase") {
        return Ok(false);
    }
    sx.sync()?;
    let level = r.v("starbase_level", t.id(sx)?)?;
    let want = r.v("level_of_size", v)?;
    if !truthy(&level) || !truthy(&want) {
        return Ok(false);
    }
    let op = e.op;
    if matches!(op, Op::Eq | Op::EqEq) {
        return Ok(same(&level, &want));
    }
    if same(&level, &want) {
        return Ok(matches!(op, Op::Ge | Op::Le));
    }
    if matches!(op, Op::Gt | Op::Ge) {
        return r.b("level_reaches", (want, level));
    }
    r.b("level_reaches", (level, want))
}

/// is_councilor_type = <councilor type> (CCouncilorTypeTrigger 0x19bed10, a leader): a council
/// position of the leader's country's government held by the leader has the type
fn is_councilor_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("leader") {
        return Ok(false);
    }
    sx.sync()?;
    let p = r.v("council_position_of_leader", t.id(sx)?)?;
    Ok(!p.is_nil() && is_str(&field(sx, &p, "type")?, v))
}

/// is_sector_capital = yes/no (CIsSectorCapitalTrigger 0x1957bf0, a planet, pop group or colony):
/// the colony is the local capital of its system's sector. Without a colony the CBoolTrigger's
/// value decides: `= no` holds (_StatusSet +0x221 and not _Status +0x220)
fn is_sector_capital(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if t.none() {
        return Ok(false);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let col = r.v("colony_of", (k, id))?;
    if !truthy(&col) {
        return Ok(!yes(e));
    }
    Ok(is_bool(&r.v("is_sector_capital", col)?, yes(e)))
}

/// has_starbase_building / has_starbase_module = <key> (CHasStarbaseComponentTriggerBase<...>
/// 0x19c57a0 / 0x19c5a70, a starbase): a building (module) of the starbase is the key; with `!=`
/// one that is not the key
fn starbase_component(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("starbase") {
        return Ok(false);
    }
    sx.sync()?;
    let neq = e.op == Op::Ne;
    for k in r.l("starbase_items", (t.id(sx)?, key))? {
        if is_str(&k, v) != neq {
            return Ok(true);
        }
    }
    Ok(false)
}

/// used_starbase_capacity_percent <op> x (CUsedStarbaseCapacityPercentTrigger 0x199d0d0, a
/// country): (the capacity used + the outposts being upgraded) / the capacity; false at capacity
/// 0. The game recomputes both daily (CCountry +0x33e8, +0x33f0): computed here the same way
fn used_starbase_capacity_percent(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let cap = r.v("starbase_capacity", t.id(sx)?)?;
    if matches!(tonumber(&cap), Some(c) if c == 0.0) {
        return Ok(None);
    }
    let used = crate::script::core::num(&r.v("starbase_capacity_used", t.id(sx)?)?)?;
    let up = crate::script::core::num(&r.v("upgrading_outposts", t.id(sx)?)?)?;
    Ok(Some((used + up) / crate::script::core::num(&cap)?))
}

/// count_starbase_sizes = { starbase_size = <ship size> count <op> n } (CCountStarbaseSizesTrigger
/// 0x19c3720, a country): the country's starbases at the size's level or after it on the
/// next_level chain
fn count_starbase_sizes(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") || e.value.text().is_some() {
        return Ok(false);
    }
    let (size, cnt) = (param(e, "starbase_size"), param(e, "count"));
    let (Some(size), Some(cnt)) = (size, cnt) else { return Ok(false) };
    let Some(size) = size.value.text() else { return Ok(false) };
    sx.sync()?;
    let want = r.v("level_of_size", size)?;
    let mut n = 0.0;
    for sb in r.l("country_starbases", t.id(sx)?)? {
        let l = r.v("starbase_level", sb)?;
        if truthy(&l) && truthy(&want) && (same(&l, &want) || r.b("level_reaches", (want.clone(), l))?) {
            n += 1.0;
        }
    }
    Ok(cnt.op.compare(n, value(sx, cnt, ctx)?))
}

fn ship_upgradable(sx: &Sx, sid: &Value) -> R<bool> {
    let s = object(sx, "ships", sid)?;
    if !truthy(&s) {
        return Ok(false);
    }
    let sdi = field(sx, &s, "ship_design_implementation")?;
    if !is_table(&sdi) {
        return Ok(false);
    }
    let Some(up) = tonumber(&field(sx, &sdi, "upgrade")?) else { return Ok(false) };
    if up == 4294967295.0 || Some(up) == tonumber(&field(sx, &sdi, "design")?) {
        return Ok(false);
    }
    Ok(!object(sx, "ship_design", &Value::Number(up))?.is_nil())
}

/// can_be_upgraded = yes/no (CCanBeUpgradedTrigger 0x19a60d0). A starbase: its level's next_level
/// exists, it is not occupied, no upgrade is queued, the next level's ship size is potential,
/// researched and possible for the controller (ship_sizes potential_country, prerequisites,
/// possible_country) and the next level's upgrade trigger holds. A ship (CShip::CanBeUpgraded
/// 0x2ac59c0): its design implementation's `upgrade` (the save's CalcLatestUpgradableDesign) is
/// another design [I: the ship's upgrade flag +0x478 and its fleet's CanUpgrade flag +0x1270 are
/// taken as set]; a fleet (CFleet::HasShipsThatCanBeUpgraded 0x29426d0): one of its ships can. A
/// megastructure is not evaluated (a miss).
fn can_be_upgraded(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("starbase") {
        if t.is("ship") {
            sx.sync()?;
            return Ok(ship_upgradable(sx, &t.id(sx)?)? == yes(e));
        } else if t.is("fleet") {
            sx.sync()?;
            let mut any = false;
            for sid in r.l("fleet_ships", t.id(sx)?)? {
                if ship_upgradable(sx, &sid)? {
                    any = true;
                    break;
                }
            }
            return Ok(any == yes(e));
        } else if t.is("megastructure") {
            sx.miss("trigger", &format!("can_be_upgraded ({})", t.kind()), ctx, Some(&e.lua))?;
            return Ok(false);
        }
        return Ok(!yes(e));
    }
    sx.sync()?;
    let level = r.v("starbase_level", t.id(sx)?)?;
    let nxt = if truthy(&level) { r.v("next_level", level)? } else { Value::Nil };
    let mut ok = false;
    if truthy(&nxt) && !r.b("has_queued_upgrade", t.id(sx)?)? {
        let owner = r.v("starbase_owner", t.id(sx)?)?;
        let size = r.v("level_field", (nxt.clone(), "ship_size"))?;
        ok = !owner.is_nil();
        if ok && truthy(&size) {
            let c = scope(sx, "country", &owner)?;
            let cctx = new_ctx(sx, &c, "can_be_upgraded")?;
            let pot = r.v("ship_size_field", (size.clone(), "potential_country"))?;
            let poss = r.v("ship_size_field", (size.clone(), "possible_country"))?;
            if matches!(pot, Value::Table(_)) && !def_trigger(sx, &pot, cctx.clone())? {
                ok = false;
            }
            if ok && matches!(poss, Value::Table(_)) && !def_trigger(sx, &poss, cctx)? {
                ok = false;
            }
            if ok {
                for tech in r.l("ship_size_prerequisites", size)? {
                    if !truthy(&super::base::e(sx, "has", ("country", owner.clone(), "tech", tech))?) {
                        ok = false;
                        break;
                    }
                }
            }
        }
        if ok {
            let up = r.v("level_field", (nxt, "potential"))?;
            if matches!(up, Value::Table(_)) {
                let cctx = new_ctx(sx, &t.sc, "can_be_upgraded")?;
                ok = def_trigger(sx, &up, cctx)?;
            }
        }
    }
    Ok(ok == yes(e))
}

/// has_fleet_order = <order> (CHasFleetOrderTrigger 0x1992000, a fleet; a ship: its fleet's): the
/// current order or one of its sub orders, or a queued order, is of that kind
fn has_fleet_order(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let fid = if t.is("fleet") {
        t.id(sx)?
    } else if t.is("ship") {
        r.v("ship_fleet", t.id(sx)?)?
    } else {
        Value::Nil
    };
    if !truthy(&fid) {
        return Ok(false);
    }
    Ok(has_str(&r.l("fleet_order_names", fid)?, v))
}

/// the ship size of a ship, of a fleet's first ship, of a starbase's station
fn scope_ship(sx: &Sx, t: &This, r: &Rt) -> R<Value> {
    if t.is("ship") {
        return t.id(sx);
    }
    if t.is("fleet") {
        return Ok(r.l("fleet_ships", t.id(sx)?)?.into_iter().next().unwrap_or(Value::Nil));
    }
    if t.is("starbase") {
        let sb = r.v("obj", ("starbase", t.id(sx)?))?;
        if !truthy(&sb) {
            return Ok(sb);
        }
        return r.v("ref", field(sx, &sb, "station")?);
    }
    Ok(Value::Nil)
}

/// is_ship_size = <ship size> (CIsShipSizeTrigger 0x1955e80): a ship's, a fleet's first ship's, a
/// starbase's station's
fn is_ship_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let ship = scope_ship(sx, &t, &r)?;
    Ok(!ship.is_nil() && is_str(&r.v("ship_size_of", ship)?, v))
}

/// is_ship_class = <class> (CIsShipClassTrigger 0x1955ab0): a fleet's `ship_class`, a ship's ship
/// size's `class`
fn is_ship_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let class = if t.is("fleet") {
        r.v("fleet_field", (t.id(sx)?, "ship_class"))?
    } else if t.is("ship") {
        let size = r.v("ship_size_of", t.id(sx)?)?;
        r.v("ship_size_field", (size, "class"))?
    } else {
        return Ok(false);
    };
    Ok(if truthy(&class) { is_str(&class, v) } else { v == "shipclass_military" })
}

/// is_ship_category = <category> (CIsShipCategoryTrigger 0x1a20f30): the ship size's
/// ship_category, a fleet's first ship's
fn is_ship_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.is("ship") && !t.is("fleet") {
        return Ok(false);
    }
    sx.sync()?;
    let ship = scope_ship(sx, &t, &r)?;
    if !truthy(&ship) {
        return Ok(false);
    }
    let size = r.v("ship_size_of", ship)?;
    Ok(is_str(&r.v("ship_size_field", (size, "ship_category"))?, v))
}

/// is_cloaked = yes/no (CIsCloakedTrigger 0x1a20280, a fleet; a ship: its fleet's): the fleet's
/// Cloaked flag (`properties = { is_cloaked = yes }`)
fn is_cloaked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let fid = if t.is("fleet") {
        t.id(sx)?
    } else if t.is("ship") {
        r.v("ship_fleet", t.id(sx)?)?
    } else {
        return Ok(false);
    };
    sx.sync()?;
    let flag = if fid.is_nil() { Value::Boolean(false) } else { r.v("fleet_property", (fid, "is_cloaked"))? };
    Ok(is_bool(&flag, yes(e)))
}

/// is_reanimated = yes/no (CIsReanimatedTrigger 0x1a20a80, a ship or fleet): the ship size's
/// IsReanimated setting (`is_reanimated = yes`); a fleet's first ship's; a fleet without ships:
/// false
fn is_reanimated(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("ship") && !t.is("fleet") {
        return Ok(false);
    }
    sx.sync()?;
    let ship = scope_ship(sx, &t, &r)?;
    if !truthy(&ship) {
        return Ok(false);
    }
    let size = r.v("ship_size_of", ship)?;
    Ok(is_bool(&r.v("ship_size_flag", (size, "is_reanimated"))?, yes(e)))
}

/// has_hyperlane_to = <system | country> (CHasHyperlaneToTrigger 0x19ace80, a system): to a
/// system, a hyperlane of this one goes there; to a country, the country owns this system or a
/// system a hyperlane goes to (CCountryBorderManager::CalcIsBorderingSystem with the border cache
/// fresh)
fn has_hyperlane_to(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("system") {
        return Ok(false);
    }
    let Some(to) = target(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    if to.is("country") {
        let c = to.id(sx)?;
        if same(&r.v("system_owner", t.id(sx)?)?, &c) {
            return Ok(true);
        }
        for n in r.l("hyperlanes", t.id(sx)?)? {
            if same(&r.v("system_owner", n)?, &c) {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    if !to.is("system") {
        return Ok(false);
    }
    Ok(has(&r.l("hyperlanes", t.id(sx)?)?, &to.id(sx)?))
}

/// is_capital_system = yes/no (CIsCapitalSystem 0x1957830, a system): the system of its owner's
/// capital; an unowned system is not
fn is_capital_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("system") {
        return Ok(false);
    }
    sx.sync()?;
    let owner = r.v("system_owner", t.id(sx)?)?;
    let is = !owner.is_nil() && same(&r.v("capital_system", owner)?, &t.id(sx)?);
    Ok(is == yes(e))
}

/// has_natural_wormhole = yes/no (CHasWormholeTrigger 0x19b8d00, a system): its
/// `natural_wormholes` is not empty
fn has_natural_wormhole(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("system") {
        return Ok(false);
    }
    sx.sync()?;
    Ok(!r.l("system_list", (t.id(sx)?, "natural_wormholes"))?.is_empty() == yes(e))
}

pub fn register(b: &mut Builder) {
    b.trigger("is_scope_valid", is_scope_valid);
    b.trigger("is_space_fauna", is_space_fauna);
    b.trigger("has_megastructure", has_megastructure);
    b.trigger("has_crisis_level", has_crisis_level);
    b.trigger("has_starbase_size", has_starbase_size);
    b.trigger("is_councilor_type", is_councilor_type);
    b.trigger("is_sector_capital", is_sector_capital);
    b.trigger("has_starbase_building", |sx, e, ctx| starbase_component(sx, e, ctx, "buildings"));
    b.trigger("has_starbase_module", |sx, e, ctx| starbase_component(sx, e, ctx, "modules"));
    numeric!(b, "used_starbase_capacity_percent", &["country"], used_starbase_capacity_percent);
    b.trigger("count_starbase_sizes", count_starbase_sizes);
    b.trigger("can_be_upgraded", can_be_upgraded);
    b.trigger("has_fleet_order", has_fleet_order);
    b.trigger("is_ship_size", is_ship_size);
    b.trigger("is_ship_class", is_ship_class);
    b.trigger("is_ship_category", is_ship_category);
    b.trigger("is_cloaked", is_cloaked);
    b.trigger("is_reanimated", is_reanimated);
    b.trigger("has_hyperlane_to", has_hyperlane_to);
    b.trigger("is_capital_system", is_capital_system);
    b.trigger("has_natural_wormhole", has_natural_wormhole);
}

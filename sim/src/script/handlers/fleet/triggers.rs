//! The fleet package's triggers (`simscript/handlers/fleet_triggers.lua`), with the numeric ones'
//! values (`eval.TVAL`, complex_trigger_modifier) and the `ship_size_in_system` amount. [V] marks
//! what the 4.5.2 Linux binary's trigger class shows; [I] what is read from the documentation and
//! the save's fields.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use mlua::{Function, Table, Value as Lv};

use super::{lua_id, lua_ids, param, text_of, unq, word, yes, Fx};
use crate::script::core::{tonumber, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::{Id, Scope};
use crate::script::tree::{Block as Script, Stmt};
use crate::script::value::lua_max;
use crate::world::{Block, Value};

/// A value's `parameters` block: `e.value` when `e` is there and that is a block.
fn params_of(sx: &Sx, e: Option<&Table>) -> R<Option<Rc<Script>>> {
    let Some(e) = e else { return Ok(None) };
    let Lv::Table(v) = e.get::<Lv>("value")? else { return Ok(None) };
    if truthy(&v.get::<Lv>("text")?) {
        return Ok(None);
    }
    Ok(Some(sx.block(&v)?))
}

/// An object's place: `coordinate = { x y origin }`.
struct Coord {
    x: f64,
    y: f64,
    origin: Option<f64>,
}

impl Fx<'_> {
    /// a ship's numeric field
    fn sfield(&self, sid: f64, key: &str) -> Option<f64> {
        self.field_num(self.ship(sid)?, key)
    }

    /// the sum of a field over a ship or fleet scope's ships, and of its max field
    fn sums(&self, sc: Option<&Scope>, key: &str, max_key: &str) -> (f64, f64, usize) {
        let (mut cur, mut max) = (0.0, 0.0);
        let ships = self.ships_of(sc);
        for &sid in &ships {
            cur += self.sfield(sid, key).unwrap_or(0.0);
            max += self.sfield(sid, max_key).unwrap_or(0.0);
        }
        (cur, max, ships.len())
    }

    /// ctx.this when it is a ship that exists
    fn ship_scope(&self, ctx: &Ctx) -> R<Option<f64>> {
        Ok(self.this_of(ctx, "ship")?.filter(|&s| self.ship(s).is_some()))
    }

    /// a ship's design and growth stage
    fn ship_design_stage(&self, sid: f64) -> Option<(f64, f64)> {
        let sdi = self.field_block(self.ship(sid)?, "ship_design_implementation")?;
        Some((self.field_ref(sdi, "design")?, self.field_num(sdi, "growth_stage").unwrap_or(0.0)))
    }

    /// the design and growth stage a ship, design or growth stage scope stands for
    fn design_stage(&self, sc: Option<&Scope>) -> Option<(f64, f64)> {
        let sc = sc?;
        if sc.is_none() {
            return None;
        }
        if self.is(sc, "ship") {
            return self.ship_design_stage(self.id(sc));
        }
        if self.is_design(sc) {
            return Some((self.id(sc), 0.0));
        }
        if self.is(sc, "ship_growth_stage") {
            let id = self.sx.scopes.borrow().get(sc).id.clone();
            let Id::Text(t) = id else { return None };
            let (d, st) = t.split_once('/')?;
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(d) || !digits(st) {
                return None;
            }
            return Some((d.parse().ok()?, st.parse().unwrap_or(0.0)));
        }
        None
    }

    /// a design's growth stage block (`growth_stages = { { ship_size ... } ... }`)
    pub(super) fn stage_block(&self, did: f64, stage: f64) -> Option<Block> {
        let gs = self.field_block(self.design(did)?, "growth_stages")?;
        if stage < 0.0 || stage.fract() != 0.0 {
            return None;
        }
        self.w.blocks(gs).get(stage as usize).copied()
    }

    /// that block's ship size
    pub(super) fn design_size(&self, did: f64, stage: f64) -> Option<String> {
        self.field_unq(self.stage_block(did, stage)?, "ship_size")
    }

    /// size_of(sc): the ship size of a ship's, design's or growth stage's stage
    fn size_of(&self, sc: Option<&Scope>) -> Option<String> {
        let (did, st) = self.design_stage(sc)?;
        self.design_size(did, st)
    }

    fn ship_size(&self, sid: f64) -> Option<String> {
        let (did, st) = self.ship_design_stage(sid)?;
        self.design_size(did, st)
    }

    /// the ship's growth (bioships: `growth` against the stage's `growth_required` [I])
    fn growth(&self, sid: f64) -> f64 {
        self.sfield(sid, "growth").unwrap_or(0.0)
    }

    fn growth_needed(&self, size: Option<&str>) -> R<Option<f64>> {
        if size.is_none() {
            return Ok(None);
        }
        match self.size_number(size, "growth_required")? {
            Some(n) => Ok(Some(n)),
            None => self.size_number(size, "max_growth"),
        }
    }

    /// a ship size's flag (engine.script.runtime's)
    pub(super) fn size_flag(&self, size: &str, flag: &str) -> R<bool> {
        Ok(truthy(&self.rt("ship_size_flag", (size, flag))?))
    }

    /// a design's name key
    pub(super) fn design_name(&self, did: f64) -> Option<String> {
        let n = self.field(self.design(did)?, "name");
        match n {
            Some(Value::Block(b)) => self.field_unq(b, "key"),
            other => self.unq_value(other),
        }
    }

    fn lease_of(&self, fid: f64) -> Option<Block> {
        self.field_block(self.fleet(fid)?, "contract")
    }

    /// an object's system coordinate { x, y, origin } (a fleet's, ship's, planet's, system's (its
    /// galactic position, origin none), starbase's station's, megastructure's)
    fn coord(&self, sc: Option<&Scope>) -> Option<Coord> {
        let sc = sc?;
        if sc.is_none() {
            return None;
        }
        let id = self.id(sc);
        let c = match &*self.kind(sc) {
            "fleet" => self.w.path(self.fleet(id)?, &["movement_manager", "coordinate"]),
            "ship" => self.field(self.ship(id)?, "coordinate"),
            "planet" => self.field(self.object("planet", id)?, "coordinate"),
            "system" => self.field(self.object("galactic_object", id)?, "coordinate"),
            "megastructure" => self.field(self.object("megastructures", id)?, "coordinate"),
            "starbase" => {
                let st = self.field_ref(self.object("starbases", id)?, "station")?;
                self.field(self.ship(st)?, "coordinate")
            }
            _ => None,
        };
        let c = c?.block()?;
        Some(Coord { x: self.field_num(c, "x").unwrap_or(0.0), y: self.field_num(c, "y").unwrap_or(0.0), origin: self.field_ref(c, "origin") })
    }

    /// the system an object is in
    fn system_of(&self, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(sc) = sc.filter(|s| !s.is_none()) else { return Ok(None) };
        if self.is(sc, "system") {
            return Ok(Some(self.id(sc)));
        }
        if let Some(o) = self.coord(Some(sc)).and_then(|c| c.origin) {
            return Ok(Some(o));
        }
        let (kind, id) = self.sx.kind_id(sc)?;
        Ok(lua_id(&self.rt("system_of", (kind, id))?))
    }

    /// a system's galactic position
    fn galactic(&self, sys: f64) -> Option<(f64, f64)> {
        let c = self.field_block(self.object("galactic_object", sys)?, "coordinate")?;
        Some((self.field_num(c, "x").unwrap_or(0.0), self.field_num(c, "y").unwrap_or(0.0)))
    }

    /// the hyperlane jumps from a system to the nearest of a set (BFS), or None
    fn jumps(&self, from: Option<f64>, targets: &HashSet<u64>) -> R<Option<f64>> {
        let Some(from) = from else { return Ok(None) };
        if targets.contains(&from.to_bits()) {
            return Ok(Some(0.0));
        }
        let mut seen = HashSet::from([from.to_bits()]);
        let mut frontier = vec![from];
        let mut d = 0.0;
        while !frontier.is_empty() && d < 1000.0 {
            d += 1.0;
            let mut next = Vec::new();
            for s in frontier {
                for n in lua_ids(self.rt("hyperlanes", s)?)? {
                    if !seen.contains(&n.to_bits()) {
                        if targets.contains(&n.to_bits()) {
                            return Ok(Some(d));
                        }
                        seen.insert(n.to_bits());
                        next.push(n);
                    }
                }
            }
            frontier = next;
        }
        Ok(None)
    }

    /// the hyperlane distance (the lanes' `length`, shortest path)
    fn lane_distance(&self, from: f64, to: f64) -> Option<f64> {
        if from == to {
            return Some(0.0);
        }
        let mut dist: HashMap<u64, f64> = HashMap::from([(from.to_bits(), 0.0)]);
        // the systems with a distance, in the order found
        let mut open = vec![from];
        let mut done: HashSet<u64> = HashSet::new();
        for _ in 0..100000 {
            let mut best: Option<(usize, f64)> = None;
            for (i, s) in open.iter().enumerate() {
                let d = dist[&s.to_bits()];
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((i, d));
                }
            }
            let (i, bd) = best?;
            let s = open.swap_remove(i);
            if s == to {
                return Some(bd);
            }
            done.insert(s.to_bits());
            let lanes = self.object("galactic_object", s).and_then(|g| self.field(g, "hyperlane"));
            for h in self.blocks_of(lanes) {
                let len = self.field_num(h, "length").unwrap_or(0.0);
                if let Some(t) = self.field_ref(h, "to") {
                    if !done.contains(&t.to_bits()) && dist.get(&t.to_bits()).is_none_or(|&d| bd + len < d) {
                        if dist.insert(t.to_bits(), bd + len).is_none() {
                            open.push(t);
                        }
                    }
                }
            }
        }
        None
    }

    /// the species a pop group, leader or species scope stands for
    fn rights_species(&self, sc: &Scope) -> Option<f64> {
        if sc.is_none() {
            return None;
        }
        let id = self.id(sc);
        match &*self.kind(sc) {
            "species" => Some(id),
            "pop_group" | "pop" => self.species_in(self.object("pop_groups", id)?),
            "leader" => self.field_ref(self.object("leaders", id)?, "species"),
            _ => None,
        }
    }

    /// `key.species`, else `species`, of a pop group or leader
    pub(super) fn species_in(&self, o: Block) -> Option<f64> {
        self.field_block(o, "key").and_then(|k| self.field_ref(k, "species")).or_else(|| self.field_ref(o, "species"))
    }

    /// the country whose rights apply: a pop group's planet owner, a leader's country, else the
    /// species' home country (None)
    fn rights_country(&self, sc: &Scope) -> R<Option<f64>> {
        let id = self.id(sc);
        match &*self.kind(sc) {
            "pop_group" | "pop" => match self.object("pop_groups", id).and_then(|g| self.field_ref(g, "planet")) {
                Some(p) => Ok(lua_id(&self.rt("planet_owner", p)?)),
                None => Ok(None),
            },
            "leader" => Ok(self.object("leaders", id).and_then(|l| self.field_ref(l, "country"))),
            _ => Ok(None),
        }
    }

    /// the country's species rights entry of a species (`species_rights`... the country's
    /// `policies`: the species' `citizenship` / `military_service` [I])
    fn rights(&self, country: Option<f64>, species: f64) -> Option<Block> {
        let c = self.object("country", country?)?;
        self.blocks_of(self.field(c, "species_rights")).into_iter().find(|&b| self.field_ref(b, "species") == Some(species))
    }

    /// the fleets bombarding a planet (an `orbital_bombardment_order` on it) [I]
    fn bombarding(&self, pid: f64) -> Vec<f64> {
        self.w
            .all("fleet")
            .into_iter()
            .map(|f| f as f64)
            .filter(|&fid| {
                let order = self.fleet(fid).and_then(|f| self.field_block(f, "current_order"));
                let bo = order.and_then(|cur| self.field_block(cur, "orbital_bombardment_order"));
                bo.is_some_and(|bo| self.field_ref(bo, "planet") == Some(pid))
            })
            .collect()
    }

    /// a define of common/defines (the first file that has it)
    fn define(&self, group: &str, key: &str, default: f64) -> R<f64> {
        let files: Table = self.call("engine.defs", "folder", "common/defines")?;
        for pair in files.pairs::<Lv, Table>() {
            let (_, f) = pair?;
            let Lv::Table(block) = f.get::<Lv>("block")? else { continue };
            if let Lv::Table(g) = self.def_field(&block, group)? {
                if let Some(v) = tonumber(&self.def_field(&g, key)?) {
                    return Ok(v);
                }
            }
        }
        Ok(default)
    }
}

// -----------------------------------------------------------------------------------------
// hit points

/// has_hp / has_max_hp / has_shield_hp / has_max_armor_hp (a ship) <op> <value>: the ship's
/// hull, max hull, shield, max armour [I]
fn ship_number(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(sid) = x.ship_scope(ctx)? else { return Ok(false) };
    sx.sync()?;
    x.cmp(x.sfield(sid, key).unwrap_or(0.0), e, ctx)
}

fn has_hp(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    ship_number(sx, e, ctx, "hitpoints")
}
fn has_max_hp(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    ship_number(sx, e, ctx, "max_hitpoints")
}
fn has_shield_hp(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    ship_number(sx, e, ctx, "shield_hitpoints")
}
fn has_max_armor_hp(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    ship_number(sx, e, ctx, "max_armor_hitpoints")
}

/// has_armor_percentage / has_shield_percentage (a ship, a fleet: its ships together) <op> <0..1>
fn percentage(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str, max_key: &str) -> R<bool> {
    let x = Fx::synced(sx)?;
    let (cur, max, n) = x.sums(sx.this(ctx)?.as_ref(), key, max_key);
    if n == 0 {
        return Ok(false);
    }
    x.cmp(if max > 0.0 { cur / max } else { 0.0 }, e, ctx)
}

fn has_armor_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    percentage(sx, e, ctx, "armor_hitpoints", "max_armor_hitpoints")
}
fn has_shield_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    percentage(sx, e, ctx, "shield_hitpoints", "max_shield_hitpoints")
}

/// is_damaged = yes/no (a ship): its hull under CShip::CalcMaxHitPoints [V 0x3b67940]
fn is_damaged(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(sid) = x.ship_scope(ctx)? else { return Ok(false) };
    sx.sync()?;
    let d = x.sfield(sid, "hitpoints").unwrap_or(0.0) < x.sfield(sid, "max_hitpoints").unwrap_or(0.0);
    Ok(d == yes(e))
}

/// fleet_integrity (a fleet) <op> <value>: its ships' (shield + hull) over their (max shield +
/// max hull), as a percentage (0..100) [I: the documented example compares with 100]
fn fleet_integrity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if !x.is(&sc, "fleet") {
        return Ok(false);
    }
    sx.sync()?;
    let (h, hm, n) = x.sums(Some(&sc), "hitpoints", "max_hitpoints");
    let (s, sm, _) = x.sums(Some(&sc), "shield_hitpoints", "max_shield_hitpoints");
    if n == 0 {
        return Ok(false);
    }
    let tot = hm + sm;
    x.cmp(if tot > 0.0 { (h + s) / tot * 100.0 } else { 0.0 }, e, ctx)
}

/// is_being_repaired = yes/no (a ship, a fleet: any of its ships): `is_being_repaired` [I]
fn is_being_repaired(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let any = x.this_ships(ctx)?.into_iter().any(|sid| x.ship(sid).is_some_and(|s| x.is_text(x.field(s, "is_being_repaired"), "yes")));
    Ok(any == yes(e))
}

// -----------------------------------------------------------------------------------------
// fleets

/// ctx.this's fleet (a ship's, or itself), then sync()
fn synced_fleet<'a>(sx: &'a Sx, ctx: &Ctx) -> R<Option<(Fx<'a>, f64)>> {
    let x = Fx::new(sx)?;
    let Some(fid) = x.this_fleet(ctx)? else { return Ok(None) };
    sx.sync()?;
    Ok(Some((x, fid)))
}

/// ctx.this when it is a fleet, then sync()
fn synced_this<'a>(sx: &'a Sx, ctx: &Ctx, kind: &str) -> R<Option<(Fx<'a>, f64)>> {
    let x = Fx::new(sx)?;
    let Some(id) = x.this_of(ctx, kind)? else { return Ok(None) };
    sx.sync()?;
    Ok(Some((x, id)))
}

/// is_in_combat = yes/no (a ship's fleet, a fleet): its combat list not empty [I]
fn is_in_combat(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_fleet(sx, ctx)? else { return Ok(false) };
    let l = x.fleet(fid).and_then(|f| x.w.path(f, &["combat", "in_combat_with"]));
    Ok(!x.blocks_of(l).is_empty() == yes(e))
}

/// is_fleet_idle = yes/no (a ship's fleet, a fleet: CFleet::IsFleetIdle [V 0x3ba95e0]): no
/// current order and not moving [I the inside]
fn is_fleet_idle(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_fleet(sx, ctx)? else { return Ok(false) };
    let Some(f) = x.fleet(fid) else { return crate::script::core::err("is_fleet_idle: the ship's fleet is gone") };
    let idle = x.field(f, "current_order").is_none()
        && x.unq_value(x.w.path(f, &["movement_manager", "state"])).as_deref().unwrap_or("move_idle") == "move_idle";
    Ok(idle == yes(e))
}

/// is_orbiting_star = yes/no (a ship's fleet, a fleet): its orbitable is its system's star
fn is_orbiting_star(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_fleet(sx, ctx)? else { return Ok(false) };
    let orbit = x.orbitable(fid);
    let star = match x.system_of_fleet(fid) {
        Some(sys) => lua_id(&x.rt("star_planet", sys)?),
        None => None,
    };
    Ok(matches!(orbit, Some(("planet", id)) if Some(id) == star) == yes(e))
}

/// has_auto_move_target = yes/no (a ship's fleet, a fleet): `auto_movement.auto_move_target`
fn has_auto_move_target(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_fleet(sx, ctx)? else { return Ok(false) };
    let t = x.fleet(fid).and_then(|f| x.path_ref(f, &["auto_movement", "auto_move_target"]));
    Ok(t.is_some() == yes(e))
}

/// has_automation_setting = <key> (a fleet): only during automated target selection; false
/// everywhere else, as documented [V the documentation]
fn has_automation_setting(_: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    // (a ctx the walker has not made a table for was not given the settings)
    let Some(c) = ctx.twin() else { return Ok(false) };
    let Lv::Table(active) = c.get::<Lv>("automation_settings")? else { return Ok(false) };
    Ok(matches!(active.get::<Lv>(word(e).unwrap_or_default())?, Lv::Boolean(true)))
}

/// is_garrison = yes/no (a fleet): the fleet's garrison flag (CFleet +0x1271 bit 2 [V
/// 0x3bf7d90]; the save's `properties.garrison` [I])
fn is_garrison(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_this(sx, ctx, "fleet")? else { return Ok(false) };
    let g = x.fleet(fid).is_some_and(|f| x.is_text(x.w.path(f, &["properties", "garrison"]), "yes"));
    Ok(g == yes(e))
}

/// is_leased = yes/no (a fleet): CFleet::GetOwnershipStatus() == 1 [V 0x3bf7260]: a lease
/// contract gives it to another controller (`contract` on the fleet [I])
fn is_leased(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_this(sx, ctx, "fleet")? else { return Ok(false) };
    Ok(x.lease_of(fid).is_some() == yes(e))
}

/// lease_days (a fleet) <op> <days>: the days left of its lease contract (0 without one) [I]
fn lease_days(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_this(sx, ctx, "fleet")? else { return Ok(false) };
    let mut left = 0.0;
    if let Some(c) = x.lease_of(fid) {
        let today = x.today()?;
        if let Some(end) = x.field_unq(c, "end_date").as_deref().and_then(super::effects::day_of) {
            left = lua_max(0.0, end - today);
        }
    }
    x.cmp(left, e, ctx)
}

/// can_go_mia = yes/no (a fleet): not a station, has ships, not already MIA [I]
fn can_go_mia(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_this(sx, ctx, "fleet")? else { return Ok(false) };
    let ok = x.fleet(fid).is_some_and(|f| {
        !x.is_text(x.w.path(f, &["properties", "station"]), "yes") && !x.fleet_ships(fid).is_empty() && x.field(f, "mia_type").is_none()
    });
    Ok(ok == yes(e))
}

/// is_constructing = <what> (a ship's fleet, a fleet): its current build order makes it: a
/// megastructure (any or of a type), a starbase, a mining or research station, an observation
/// post, or a ship of a class [I]
fn is_constructing(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, fid)) = synced_fleet(sx, ctx)? else { return Ok(false) };
    let want = word(e);
    let Some(cur) = x.fleet(fid).and_then(|f| x.field_block(f, "current_order")) else { return Ok(false) };
    if let Some(mo) = x.field_block(cur, "build_megastructure_order") {
        return Ok(want.as_deref() == Some("megastructure") || x.field_unq(mo, "type") == want);
    }
    if let Some(so) = x.field_block(cur, "build_orbital_station_order") {
        let class = x.field_unq(so, "class");
        let mapped = class.as_deref().and_then(|c| match c {
            "shipclass_starbase" => Some("starbase"),
            "shipclass_mining_station" => Some("mining_station"),
            "shipclass_research_station" => Some("research_station"),
            "shipclass_observation_station" => Some("observation_post"),
            _ => None,
        });
        return Ok(mapped == want.as_deref() || class == want);
    }
    Ok(false)
}

/// has_status = <status> (a ship, a fleet: any ship): the colossus weapon's status (charging,
/// firing: the ship's `status` [I])
fn has_status(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let want = word(e);
    Ok(x.this_ships(ctx)?.into_iter().any(|sid| x.ship(sid).is_some_and(|s| x.field_unq(s, "status") == want)))
}

/// has_cloaking_strength / has_cloaking_detection (a ship, a fleet; a starbase for detection)
/// <op> <value>: the ships' modifier (ship_cloaking_strength_add / ship_cloaking_detection_add),
/// the fleet's the highest [I]
fn cloaking(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let mut ships = x.ships_of(Some(&sc));
    if x.is(&sc, "starbase") {
        ships = x.object("starbases", x.id(&sc)).and_then(|sb| x.field_ref(sb, "station")).into_iter().collect();
    }
    let mut best: Option<f64> = None;
    for sid in ships {
        let modifiers = x.module("engine.economy")?.get::<Lv>("modifiers")?;
        let v = match modifiers {
            Lv::Function(f) => match f.call::<Lv>(("ship", sid))? {
                Lv::Table(m) => tonumber(&m.get::<Lv>(key)?).unwrap_or(0.0),
                _ => 0.0,
            },
            _ => 0.0,
        };
        if best.is_none_or(|b| v > b) {
            best = Some(v);
        }
    }
    match best {
        Some(b) => x.cmp(b, e, ctx),
        None => Ok(false),
    }
}

fn has_cloaking_strength(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    cloaking(sx, e, ctx, "ship_cloaking_strength_add")
}
fn has_cloaking_detection(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    cloaking(sx, e, ctx, "ship_cloaking_detection_add")
}

/// has_ship_owner_type = country | federation | galactic_community | global_ship_design (a
/// ship, fleet, design, growth stage): the design's owner type: a global design (owned by no
/// country's collection: the global designs), a federation's, the community's, else country [I]
fn has_ship_owner_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let stage = if x.is(&sc, "fleet") {
        x.fleet_ships(x.id(&sc)).first().and_then(|&s| x.ship_design_stage(s))
    } else {
        x.design_stage(Some(&sc))
    };
    let Some((did, _)) = stage else { return Ok(false) };
    let owner_type = match x.design(did) {
        None => None,
        Some(d) => match x.field_unq(d, "ship_owner_type") {
            Some(t) => Some(t),
            None => {
                let owned = x.w.all("country").into_iter().any(|c| x.owned_designs(c as f64).contains(&did));
                Some(if owned { "country" } else { "global_ship_design" }.to_string())
            }
        },
    };
    Ok(owner_type == word(e))
}

// -----------------------------------------------------------------------------------------
// designs, sizes, growth

/// has_role = <role> (a design, a growth stage): the stage's `ai_role` / the design's `role` [I]
fn has_role(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let Some((did, st)) = x.design_stage(sx.this(ctx)?.as_ref()) else { return Ok(false) };
    let want = word(e);
    if x.design(did).is_some_and(|d| x.field_unq(d, "role") == want) {
        return Ok(true);
    }
    Ok(x.stage_block(did, st).is_some_and(|b| x.field_unq(b, "role") == want || x.field_unq(b, "ai_role") == want))
}

/// is_designable = yes/no (a ship, a fleet: all ships, a design, a growth stage): its ship
/// size's `designable` (ship_sizes) [I]
fn is_designable(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let sizes: Vec<Option<String>> = if x.is(&sc, "fleet") {
        x.fleet_ships(x.id(&sc)).into_iter().map(|s| x.ship_size(s)).collect()
    } else {
        vec![x.size_of(Some(&sc))]
    };
    if sizes.is_empty() {
        return Ok(false);
    }
    for size in sizes {
        let designable = match x.size_def(size.as_deref())? {
            Some(b) => x.def_is(&b, "designable", "yes")?,
            None => false,
        };
        if !designable {
            return Ok(!yes(e));
        }
    }
    Ok(yes(e))
}

/// ship_size_multiplier (a ship, a growth stage) <op> <v>: its ship size's size_multiplier
fn ship_size_multiplier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let Some(size) = x.size_of(sx.this(ctx)?.as_ref()) else { return Ok(false) };
    let m = x.size_number(Some(&size), "size_multiplier")?.unwrap_or(1.0);
    x.cmp(m, e, ctx)
}

/// (as a value: the size multiplier, 0 without a ship size)
fn ship_size_multiplier_value(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let x = Fx::synced(sx)?;
    match x.size_of(sx.this(ctx)?.as_ref()) {
        Some(size) => Ok(Some(x.size_number(Some(&size), "size_multiplier")?.unwrap_or(1.0))),
        None => Ok(Some(0.0)),
    }
}

/// count_ship_size_in_system (a system) = { count limit }: the sum of the size_multiplier of
/// the ships present for which the limit holds. The weight is `AMOUNTS[..].weight(scope)`, a Lua
/// function: it reaches Rust as a value of its own, `e` = `{ scope = s }`.
fn ship_size_weight(sx: &Sx, _: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let s = match e {
        Some(e) => sx.scope_of(&e.raw_get::<Lv>("scope")?)?,
        None => None,
    };
    let x = Fx::synced(sx)?;
    let size = x.size_of(s.as_ref());
    Ok(Some(x.size_number(size.as_deref(), "size_multiplier")?.unwrap_or(1.0)))
}

const SIZE_WEIGHT: &str = "ship_size_in_system:weight";

/// `AMOUNTS.ship_size_in_system = { list = "ship_in_system", weight = function(s) }`
fn ship_size_amount(sx: &Sx) -> R<()> {
    let lua = sx.lua()?;
    let value: Function = sx.m.raw_get::<Table>("TVAL")?.raw_get(SIZE_WEIGHT)?;
    let weight = lua.create_function(move |lua, s: Lv| {
        let e = lua.create_table()?;
        e.raw_set("scope", s)?;
        value.call::<Lv>((lua.create_table()?, e))
    })?;
    let amount = lua.create_table()?;
    amount.raw_set("list", "ship_in_system")?;
    amount.raw_set("weight", weight)?;
    sx.amounts.raw_set("ship_size_in_system", amount)
}

/// is_growth_complete = yes/no (a ship): its growth reached what its stage needs
fn is_growth_complete(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(sid) = x.ship_scope(ctx)? else { return Ok(false) };
    sx.sync()?;
    let need = x.growth_needed(x.size_of(sx.this(ctx)?.as_ref()).as_deref())?;
    Ok(need.is_some_and(|n| x.growth(sid) >= n) == yes(e))
}

/// bioship_can_grow = yes/no (a ship): a stage needing growth, not complete, not space fauna [I]
fn bioship_can_grow(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(sid) = x.ship_scope(ctx)? else { return Ok(false) };
    sx.sync()?;
    let size = x.size_of(sx.this(ctx)?.as_ref());
    let need = x.growth_needed(size.as_deref())?;
    let fauna = match &size {
        Some(s) => x.size_flag(s, "is_space_fauna_ship")?,
        None => false,
    };
    let can = !fauna && need.is_some_and(|n| x.growth(sid) < n);
    Ok(can == yes(e))
}

/// can_be_reanimated = yes/no (a ship, a growth stage): its ship size is space fauna with a
/// reanimated form (`reanimated_ship_size` / the size's `can_be_reanimated` [I])
fn can_be_reanimated(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let size = x.size_of(sx.this(ctx)?.as_ref());
    let can = match x.size_def(size.as_deref())? {
        Some(b) => x.def_is(&b, "can_be_reanimated", "yes")? || !x.def_field(&b, "reanimated_ship_size")?.is_nil(),
        None => false,
    };
    Ok(can == yes(e))
}

// -----------------------------------------------------------------------------------------
// countries

/// has_existing_ship_design = <name> (a country): a design of its collection with that name key
fn has_existing_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, c)) = synced_this(sx, ctx, "country")? else { return Ok(false) };
    let want = word(e);
    Ok(x.owned_designs(c).into_iter().any(|d| x.design_name(d) == want))
}

/// used_naval_capacity_integer (a country) <op> <n>: `used_naval_capacity`
fn used_naval_capacity_integer(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, c)) = synced_this(sx, ctx, "country")? else { return Ok(false) };
    let used = x.object("country", c).and_then(|c| x.field_num(c, "used_naval_capacity")).unwrap_or(0.0);
    x.cmp(used.floor(), e, ctx)
}

/// CCountry::CalcNavalCapacity (engine.ai.navy)
fn max_cap(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some((x, c)) = synced_this(sx, ctx, "country")? else { return Ok(None) };
    let navy = x.module("engine.ai.navy")?;
    let cap = match navy.get::<Lv>("naval_capacity")? {
        Lv::Function(f) => f.call::<Lv>(c)?,
        _ => Lv::Nil,
    };
    let cap = match tonumber(&cap) {
        Some(n) => n,
        None => x.object("country", c).and_then(|c| x.field_num(c, "naval_capacity")).unwrap_or(0.0),
    };
    Ok(Some(cap.floor()))
}

/// max_naval_capacity (a country) <op> <n>
fn max_naval_capacity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    match max_cap(sx, ctx)? {
        Some(cap) => Fx::new(sx)?.cmp(cap, e, ctx),
        None => Ok(false),
    }
}

/// (as a value, complex_trigger_modifier: the capacity)
fn max_naval_capacity_value(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    Ok(Some(max_cap(sx, ctx)?.unwrap_or(0.0)))
}

/// the naval cap used (size_multiplier, military non-civilian ships) of the scope's controlled
/// ships for which the block's limit holds
fn used_cap(sx: &Sx, sc: &Scope, block: Option<&Rc<Script>>, ctx: &Ctx) -> R<f64> {
    let x = Fx::synced(sx)?;
    let ships = if x.is(sc, "country") {
        let mut ships = Vec::new();
        for fid in lua_ids(x.rt("controlled_fleets", x.id(sc))?)? {
            ships.extend(x.fleet_ships(fid));
        }
        ships
    } else {
        x.ships_of(Some(sc))
    };
    let limit = block.and_then(|b| b.stmts.iter().rev().find(|s| &*s.lk == "limit"));
    let mut total = 0.0;
    for sid in ships {
        let fleet = x.ship_fleet(sid).and_then(|f| x.fleet(f));
        if !fleet.is_some_and(|f| x.field_unq(f, "ship_class").as_deref() == Some("shipclass_military")) {
            continue;
        }
        let s2 = x.scope("ship", sid)?;
        if let Some(limit) = limit {
            // (eval.trigger of a value that is no block holds)
            if let Some(limit) = limit.value.block() {
                if !sx.eval_trigger(limit, &sx.push(ctx, Some(s2)), &[])? {
                    continue;
                }
            }
        }
        total += x.size_number(x.ship_size(sid).as_deref(), "size_multiplier")?.unwrap_or(1.0);
    }
    Ok(total)
}

/// count_used_naval_cap (a country, ship, fleet) = { limit value <op> n }
fn count_used_naval_cap(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    let Some(block) = e.value.block() else { return Ok(false) };
    if sc.is_none() {
        return Ok(false);
    }
    let used = used_cap(sx, &sc, Some(block), ctx)?;
    Fx::new(sx)?.block_value(e, ctx, used)
}

/// (as a value: the naval cap used, the `parameters = { limit }` block's limit)
fn count_used_naval_cap_value(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let sc = sx.this_some(ctx)?;
    if sc.is_none() {
        return Ok(Some(0.0));
    }
    let params = params_of(sx, e)?;
    Ok(Some(used_cap(sx, &sc, params.as_ref(), ctx)?))
}

/// is_ai_ship_role = { ship_size role } (a country): the role is among the country's roles for
/// that size (`ai_ship_role_overrides`, every entry of a weighted block), else the size's own
/// `ai_ship_data` roles [I]
fn is_ai_ship_role(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(false) };
    if e.value.block().is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let (Some(size), Some(role)) = (text_of(param(&e.value, "ship_size")), text_of(param(&e.value, "role"))) else { return Ok(false) };
    let overrides = x.object("country", c).and_then(|c| x.field_block(c, "ai_ship_role_overrides"));
    let mut found_size = false;
    if let Some(ov) = overrides {
        for (k, ent) in x.w.statements(ov) {
            if unq(&x.w.str(k)) != size {
                continue;
            }
            found_size = true;
            match x.w.value(ent) {
                Some(Value::Block(v)) => {
                    if x.w.statements(v).into_iter().any(|(rk, _)| unq(&x.w.str(rk)) == role) {
                        return Ok(true);
                    }
                }
                other => {
                    if x.unq_value(other).as_deref() == Some(role.as_str()) {
                        return Ok(true);
                    }
                }
            }
        }
    }
    if found_size {
        return Ok(false);
    }
    let Some(b) = x.size_def(Some(&size))? else { return Ok(false) };
    if let Lv::Table(ai) = x.def_field(&b, "ai_ship_data")? {
        for i in 1..=ai.raw_len() {
            let Lv::Table(s) = ai.raw_get::<Lv>(i)? else { continue };
            if !truthy(&s.get::<Lv>("op")?) {
                continue;
            }
            if let Lv::Table(key) = s.get::<Lv>("key")? {
                let text: String = key.get("text")?;
                if unq(&text) == role {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// num_killed_ships = { target value <op> n } (a country): the ships of the target it destroyed
/// (the country's `killed_ships = { { country count } }`, kept by engine.fleets.combat [I])
fn num_killed_ships(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(false) };
    if e.value.block().is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let target = x.target_of(param(&e.value, "target"), ctx)?.map(|t| x.id(&t));
    let l = x.object("country", c).and_then(|c| x.field(c, "killed_ships"));
    let mut n = 0.0;
    for b in x.blocks_of(l) {
        if target.is_some() && x.field_ref(b, "country") == target {
            n += x.field_num(b, "count").unwrap_or(0.0);
        }
    }
    x.block_value(e, ctx, n)
}

/// num_armies (a country: its armies; a planet or ship colony: its colony's) <op> <n>
fn num_armies(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let n = if x.is(&sc, "country") {
        x.ids_in(x.object("country", x.id(&sc)), "owned_armies").len()
    } else {
        let c = x.colony_of(Some(&sc))?.and_then(|cid| x.object("colony", cid));
        x.ids_in(c, "army").len()
    };
    x.cmp(n as f64, e, ctx)
}

/// has_army = yes/no (a planet or ship colony): its colony has an army
fn has_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let c = x.this_colony(ctx)?.and_then(|cid| x.object("colony", cid));
    Ok(!x.ids_in(c, "army").is_empty() == yes(e))
}

// -----------------------------------------------------------------------------------------
// armies

/// is_army = <target> (an army) / is_ship = <target> (a ship): the same one
fn same_object(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(id) = x.this_of(ctx, kind)? else { return Ok(false) };
    Ok(x.target_of(Some(e), ctx)?.is_some_and(|t| x.is(&t, kind) && x.id(&t) == id))
}

fn is_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    same_object(sx, e, ctx, "army")
}
fn is_ship(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    same_object(sx, e, ctx, "ship")
}

/// is_defensive_army = yes/no (an army): its army type's `defensive = yes` [I]
fn is_defensive_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, a)) = synced_this(sx, ctx, "army")? else { return Ok(false) };
    let def = match x.army(a).and_then(|a| x.field_unq(a, "type")) {
        Some(t) => match x.def_block("common/armies", &t)? {
            Some(b) => x.def_is(&b, "defensive", "yes")?,
            None => false,
        },
        None => false,
    };
    Ok(def == yes(e))
}

/// is_in_frontline = yes/no (an army): in its ground combat (CArmy::GetGroundCombat [V
/// 0x3c14890]) and among the combat width's first of its side [I: the width not modelled: in
/// the combat]
fn is_in_frontline(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, a)) = synced_this(sx, ctx, "army")? else { return Ok(false) };
    let g = x.army(a).and_then(|a| x.field_ref(a, "ground_combat"));
    Ok(g.is_some_and(|g| x.object("ground_combat", g).is_some()) == yes(e))
}

// -----------------------------------------------------------------------------------------
// bombardment

/// has_orbital_bombardment = yes/no (a planet): a fleet bombards it (COrbitalBombardmentTrigger
/// 0x3bb9750: the carrier's bombarding fleet [V the call; I the field])
fn has_orbital_bombardment(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, pid)) = synced_this(sx, ctx, "planet")? else { return Ok(false) };
    Ok(!x.bombarding(pid).is_empty() == yes(e))
}

/// has_orbital_bombardment_stance = <stance> (a planet): a fleet bombarding it with that stance
/// (`ground_support_stance`... the fleet's `bombardment_stance`) [I]
fn has_orbital_bombardment_stance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((x, pid)) = synced_this(sx, ctx, "planet")? else { return Ok(false) };
    let want = word(e);
    Ok(x.bombarding(pid).into_iter().any(|fid| x.fleet(fid).is_some_and(|f| x.field_unq(f, "bombardment_stance") == want)))
}

// -----------------------------------------------------------------------------------------
// distances

/// compare_distance = { closer_object further_object } (an object): closer to the first than
/// to the second, within one system (CCompareDistanceTrigger 0x3b658a0 [V the class]) [I]
fn compare_distance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.block().is_none() {
        return Ok(false);
    }
    let x = Fx::synced(sx)?;
    let a = x.target_of(param(&e.value, "closer_object"), ctx)?;
    let b = x.target_of(param(&e.value, "further_object"), ctx)?;
    let (me, ca, cb) = (x.coord(sx.this(ctx)?.as_ref()), x.coord(a.as_ref()), x.coord(b.as_ref()));
    let (Some(me), Some(ca), Some(cb)) = (me, ca, cb) else { return Ok(false) };
    if ca.origin != me.origin || cb.origin != me.origin {
        return Ok(false);
    }
    let da = (me.x - ca.x).powf(2.0) + (me.y - ca.y).powf(2.0);
    let db = (me.x - cb.x).powf(2.0) + (me.y - cb.y).powf(2.0);
    Ok(da < db)
}

/// distance_to_capital (a planet, ship, system) <op> <jumps>: the jumps from its system to its
/// owner's (the system's owner's) capital system [I]
fn distance_to_capital(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let sys = x.system_of(Some(&sc))?;
    let mut owner = match sys {
        Some(s) => x.world_map("system_owner", s)?,
        None => None,
    };
    if owner.is_none() && x.is(&sc, "planet") {
        owner = lua_id(&x.rt("planet_owner", x.id(&sc))?);
    }
    if owner.is_none() && x.is(&sc, "ship") {
        owner = x.fleet_owner(x.ship_fleet(x.id(&sc)).unwrap_or(-1.0))?;
    }
    let Some(owner) = owner else { return Ok(false) };
    let Some(cap) = lua_id(&x.rt("capital_system", owner)?) else { return Ok(false) };
    match x.jumps(sys, &HashSet::from([cap.to_bits()]))? {
        Some(d) => x.cmp(d, e, ctx),
        None => Ok(false),
    }
}

/// distance_to_core_percent (any object) <op> <pct>: its system's distance from the galaxy's
/// centre over the farthest system's, x100 [I]
fn distance_to_core_percent(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::synced(sx)?;
    let this = sx.this(ctx)?;
    let mut sys = x.system_of(this.as_ref())?;
    if sys.is_none() {
        let sc = x.this(ctx)?;
        if x.is(&sc, "country") {
            sys = lua_id(&x.rt("capital_system", x.id(&sc))?);
        }
    }
    let Some((px, py)) = sys.and_then(|s| x.galactic(s)) else { return Ok(false) };
    let rim = match x.cache(|c| c.rim)? {
        Some(r) => r,
        None => {
            let mut rim = 0.0;
            for s in x.w.all("galactic_object") {
                if let Some((sx_, sy)) = x.galactic(s as f64) {
                    rim = lua_max(rim, (sx_ * sx_ + sy * sy).sqrt());
                }
            }
            x.cache(|c| c.rim = Some(rim))?;
            rim
        }
    };
    let pct = if rim > 0.0 { (px * px + py * py).sqrt() / rim * 100.0 } else { 0.0 };
    x.cmp(pct, e, ctx)
}

/// distance_to_empire = { who distance use_bypasses type } (a planet, ship, fleet, system): the
/// distance from its system to the nearest system the empire owns, hyperlane jumps or galactic
/// (euclidean) units, at most `distance` [I]
fn distance_to_empire(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.block().is_none() {
        return Ok(false);
    }
    let x = Fx::synced(sx)?;
    let who = x.target_of(param(&e.value, "who"), ctx)?;
    let sys = x.system_of(sx.this(ctx)?.as_ref())?;
    let (Some(who), Some(sys)) = (who.filter(|w| x.is(w, "country")), sys) else { return Ok(false) };
    let max = x.value_or(param(&e.value, "distance"), ctx, 0.0)?;
    let who = x.id(&who);
    let mut owned = HashSet::new();
    if let Lv::Table(owners) = x.module("engine.world")?.get::<Lv>("system_owner")? {
        for pair in owners.pairs::<f64, Lv>() {
            let (s, o) = pair?;
            if tonumber(&o) == Some(who) {
                owned.insert(s.to_bits());
            }
        }
    }
    if owned.is_empty() {
        return Ok(false);
    }
    if text_of(param(&e.value, "type")).as_deref() == Some("euclidean") {
        let Some((px, py)) = x.galactic(sys) else { return Ok(false) };
        let mut best: Option<f64> = None;
        for &s in &owned {
            if let Some((ox, oy)) = x.galactic(f64::from_bits(s)) {
                let d = ((ox - px).powf(2.0) + (oy - py).powf(2.0)).sqrt();
                if best.is_none_or(|b| d < b) {
                    best = Some(d);
                }
            }
        }
        return Ok(best.is_some_and(|b| b <= max));
    }
    Ok(x.jumps(Some(sys), &owned)?.is_some_and(|d| d <= max))
}

/// has_access_fleet = <country> (a system): the country may enter it: its own or unowned, or
/// its owner gives the country access (not closed borders, not at war: engine.diplomacy) [I]
fn has_access_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(system) = x.this_of(ctx, "system")? else { return Ok(false) };
    let Some(who) = x.target_of(Some(e), ctx)?.filter(|w| x.is(w, "country")) else { return Ok(false) };
    sx.sync()?;
    let who = x.id(&who);
    let owner = match x.world_map("system_owner", system)? {
        Some(o) if o != who => o,
        _ => return Ok(true),
    };
    let d = x.module("engine.diplomacy")?;
    if let Lv::Function(at_war) = d.get::<Lv>("at_war_with")? {
        if truthy(&at_war.call::<Lv>((owner, who))?) {
            return Ok(true);
        }
    }
    if let (Lv::Function(relation), Lv::Function(rflag)) = (d.get::<Lv>("relation")?, d.get::<Lv>("rflag")?) {
        let rel: Lv = relation.call((owner, who))?;
        if truthy(&rel) && truthy(&rflag.call::<Lv>((rel, "closed_borders"))?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// hostile_military_power = { who safety_buffer value <op> n } (a system): the military power of
/// the fleets there hostile to who (engine.fleets.combat's hostility), x ENEMY_FLEET_POWER_MULT
/// with safety_buffer [I]
fn hostile_military_power(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Fx::new(sx)?;
    let Some(system) = x.this_of(ctx, "system")? else { return Ok(false) };
    if e.value.block().is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let Some(who) = x.target_of(param(&e.value, "who"), ctx)? else { return Ok(false) };
    let who = x.id(&who);
    let combat = x.module("engine.fleets.combat")?;
    let mut total = 0.0;
    for fid in lua_ids(x.rt("system_list", (system, "fleet_presence"))?)? {
        let Some(owner) = x.fleet_owner(fid)? else { continue };
        let Lv::Function(hostile) = combat.get::<Lv>("hostile")? else { continue };
        if truthy(&hostile.call::<Lv>((who, owner))?) {
            total += x.fleet(fid).and_then(|f| x.field_num(f, "military_power")).unwrap_or(0.0);
        }
    }
    if param(&e.value, "safety_buffer").is_some_and(yes) {
        total *= x.define("NAI", "ENEMY_FLEET_POWER_MULT", 1.2)?;
    }
    x.block_value(e, ctx, total)
}

// -----------------------------------------------------------------------------------------
// debris

/// the debris' ships of the parameters' size (`debris.ships = { { ship_size count } }` [I])
fn debris_ships(sx: &Sx, sc: &Scope, params: &Rc<Script>) -> R<f64> {
    let x = Fx::synced(sx)?;
    let want = text_of(params.stmts.iter().rev().find(|s| &*s.lk == "ship_size").map(|s| &**s));
    let l = x.object("debris", x.id(sc)).and_then(|d| x.field(d, "ships"));
    let mut n = 0.0;
    for b in x.blocks_of(l) {
        if x.field_unq(b, "ship_size") == want {
            n += x.field_num(b, "count").unwrap_or(1.0);
        }
    }
    Ok(n)
}

/// num_ships_in_debris = { ship_size value <op> n } (a debris): its ships of that size
fn num_ships_in_debris(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    let Some(block) = e.value.block() else { return Ok(false) };
    if sc.is_none() || !sx.kind_is(&sc, "debris") {
        return Ok(false);
    }
    let n = debris_ships(sx, &sc, block)?;
    Fx::new(sx)?.block_value(e, ctx, n)
}

/// (as a value: the count, `parameters = { ship_size }`)
fn num_ships_in_debris_value(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let sc = sx.this_some(ctx)?;
    if sc.is_none() || !sx.kind_is(&sc, "debris") {
        return Ok(Some(0.0));
    }
    match params_of(sx, e)? {
        Some(p) => Ok(Some(debris_ships(sx, &sc, &p)?)),
        None => Ok(Some(0.0)),
    }
}

// -----------------------------------------------------------------------------------------
// citizenship and military service (pops, pop groups, leaders, species)

/// has_citizenship_rights = yes/no: the species has full citizenship (citizenship_full,
/// _assimilation, _robot_full ... a type whose `rights = yes` [I])
fn has_citizenship_rights(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    let x = Fx::synced(sx)?;
    let Some(species) = x.rights_species(&sc) else { return Ok(false) };
    let country = x.rights_country(&sc)?;
    let cit = x.rights(country, species).and_then(|b| x.field_unq(b, "citizenship")).unwrap_or_else(|| "citizenship_full".to_string());
    let full = cit.contains("full");
    let has = match x.def_block("common/species_rights", &cit)? {
        Some(b) => {
            let r = x.def_field(&b, "rights")?;
            (r.is_nil() && full) || matches!(&r, Lv::String(s) if s.as_bytes() == b"yes")
        }
        None => full,
    };
    Ok(has == yes(e))
}

/// former_citizenship_type / former_military_service_type = <type> (a pop group): the type it had
/// before the last change (`former_citizenship` / `former_military_service` [I])
fn former_type(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    let x = Fx::synced(sx)?;
    let Some(species) = x.rights_species(&sc) else { return Ok(false) };
    let country = x.rights_country(&sc)?;
    Ok(x.rights(country, species).is_some_and(|b| x.field_unq(b, key) == word(e)))
}

fn former_citizenship_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    former_type(sx, e, ctx, "former_citizenship")
}
fn former_military_service_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    former_type(sx, e, ctx, "former_military_service")
}

// -----------------------------------------------------------------------------------------
// distance as a value

/// complex_trigger_modifier = { trigger = distance parameters = { source type same_solar_system
/// } }: the number CDistanceTrigger compares (0x1964df0 [V the class]): with same_solar_system,
/// the two objects' distance inside their system (none apart: 0 [I]); type = euclidean, the
/// systems' galactic distance; else the hyperlane distance (the lanes' `length`, shortest path)
/// [I]
fn distance_value(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let sc = sx.this_some(ctx)?;
    if sc.is_none() {
        return Ok(Some(0.0));
    }
    let Some(p) = params_of(sx, e)? else { return Ok(Some(0.0)) };
    Ok(Some(distance(sx, &sc, &p, ctx)?))
}

fn distance(sx: &Sx, sc: &Scope, p: &Script, ctx: &Ctx) -> R<f64> {
    let get = |name: &str| p.stmts.iter().rev().find(|s| &*s.lk == name).map(|s| &**s);
    let x = Fx::new(sx)?;
    let Some(src) = x.target_of(get("source"), ctx)? else { return Ok(0.0) };
    sx.sync()?;
    if get("same_solar_system").is_some_and(yes) {
        let (Some(a), Some(b)) = (x.coord(Some(sc)), x.coord(Some(&src))) else { return Ok(0.0) };
        if a.origin != b.origin {
            return Ok(0.0);
        }
        return Ok(((a.x - b.x).powf(2.0) + (a.y - b.y).powf(2.0)).sqrt());
    }
    let (sa, sb) = (x.system_of(Some(sc))?, x.system_of(Some(&src))?);
    let (Some(sa), Some(sb)) = (sa, sb) else { return Ok(0.0) };
    if text_of(get("type")).as_deref() == Some("euclidean") {
        let (Some((ax, ay)), Some((bx, by))) = (x.galactic(sa), x.galactic(sb)) else { return Ok(0.0) };
        return Ok(((ax - bx).powf(2.0) + (ay - by).powf(2.0)).sqrt());
    }
    Ok(x.lane_distance(sa, sb).unwrap_or(0.0))
}

pub(super) fn register(b: &mut Builder) {
    b.trigger("has_hp", has_hp);
    b.trigger("has_max_hp", has_max_hp);
    b.trigger("has_shield_hp", has_shield_hp);
    b.trigger("has_max_armor_hp", has_max_armor_hp);
    b.trigger("has_armor_percentage", has_armor_percentage);
    b.trigger("has_shield_percentage", has_shield_percentage);
    b.trigger("is_damaged", is_damaged);
    b.trigger("fleet_integrity", fleet_integrity);
    b.trigger("is_being_repaired", is_being_repaired);
    b.trigger("is_in_combat", is_in_combat);
    b.trigger("is_fleet_idle", is_fleet_idle);
    b.trigger("is_orbiting_star", is_orbiting_star);
    b.trigger("has_auto_move_target", has_auto_move_target);
    b.trigger("has_automation_setting", has_automation_setting);
    b.trigger("is_garrison", is_garrison);
    b.trigger("is_leased", is_leased);
    b.trigger("lease_days", lease_days);
    b.trigger("can_go_mia", can_go_mia);
    b.trigger("is_constructing", is_constructing);
    b.trigger("has_status", has_status);
    b.trigger("has_cloaking_strength", has_cloaking_strength);
    b.trigger("has_cloaking_detection", has_cloaking_detection);
    b.trigger("has_ship_owner_type", has_ship_owner_type);
    b.trigger("has_role", has_role);
    b.trigger("is_designable", is_designable);
    b.trigger("ship_size_multiplier", ship_size_multiplier);
    b.value("ship_size_multiplier", ship_size_multiplier_value);
    b.value(SIZE_WEIGHT, ship_size_weight);
    b.setup(ship_size_amount);
    b.trigger("is_growth_complete", is_growth_complete);
    b.trigger("bioship_can_grow", bioship_can_grow);
    b.trigger("can_be_reanimated", can_be_reanimated);
    b.trigger("has_existing_ship_design", has_existing_ship_design);
    b.trigger("used_naval_capacity_integer", used_naval_capacity_integer);
    b.trigger("max_naval_capacity", max_naval_capacity);
    b.value("max_naval_capacity", max_naval_capacity_value);
    b.trigger("count_used_naval_cap", count_used_naval_cap);
    b.value("count_used_naval_cap", count_used_naval_cap_value);
    b.trigger("is_ai_ship_role", is_ai_ship_role);
    b.trigger("num_killed_ships", num_killed_ships);
    b.trigger("num_armies", num_armies);
    b.trigger("has_army", has_army);
    b.trigger("is_army", is_army);
    b.trigger("is_ship", is_ship);
    b.trigger("is_defensive_army", is_defensive_army);
    b.trigger("is_in_frontline", is_in_frontline);
    b.trigger("has_orbital_bombardment", has_orbital_bombardment);
    b.trigger("has_orbital_bombardment_stance", has_orbital_bombardment_stance);
    b.trigger("compare_distance", compare_distance);
    b.trigger("distance_to_capital", distance_to_capital);
    b.trigger("distance_to_core_percent", distance_to_core_percent);
    b.trigger("distance_to_empire", distance_to_empire);
    b.trigger("has_access_fleet", has_access_fleet);
    b.trigger("hostile_military_power", hostile_military_power);
    b.trigger("num_ships_in_debris", num_ships_in_debris);
    b.value("num_ships_in_debris", num_ships_in_debris_value);
    b.trigger("has_citizenship_rights", has_citizenship_rights);
    b.trigger("former_citizenship_type", former_citizenship_type);
    b.trigger("former_military_service_type", former_military_service_type);
    b.value("distance", distance_value);
}

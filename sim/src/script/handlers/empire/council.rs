//! `simscript/handlers/empire_council.lua`: the galactic council's effects (membership, permanent
//! seats, size, veto, emergency measures, the emperor's authority) and the federation's free
//! migration. The community is the top-level `galactic_community` block (CGalacticCommunity,
//! g_CurrentGameState +0x748; WriteMembers 0x25cf220) [V]; the shared notes'
//! empire_re/coverage_effects_council.md has the layout.
//!
//! The block is `world.meta.galactic_community`, a store block in every save read so far. When it
//! is not one, the Lua made a plain table there and wrote into it through the world's writers;
//! that path is kept in Lua ([`LUA_GC`]), so what it does (an error, as a rule) stays the same.

use mlua::{Function, Value as Lv};

use super::{Define, Ex};
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;
use crate::world::{lua_tostring, Block, Token, Value as W};

pub fn register(b: &mut Builder) {
    b.effect("add_to_galactic_council", add_to_galactic_council);
    b.effect("remove_from_galactic_council", remove_from_galactic_council);
    b.effect("add_permanent_councillor", add_permanent_councillor);
    b.effect("remove_permanent_councillor", remove_permanent_councillor);
    b.effect("set_council_size", set_council_size);
    b.effect("increase_council_size", |sx, e, _| {
        if yes(e) {
            let x = Ex::new(sx)?;
            let n = add(&council_size(&x)?, 1.0)?;
            set_size(&x, n)?;
        }
        Ok(())
    });
    b.effect("decrease_council_size", |sx, e, _| {
        if yes(e) {
            let x = Ex::new(sx)?;
            let n = add(&council_size(&x)?, -1.0)?;
            set_size(&x, n)?;
        }
        Ok(())
    });
    // set_council_veto / set_council_emergency_measures = yes|no (CSetCouncilVetoEffect 0x37ff720,
    // CSetCouncilEmergencyMeasuresEffect 0x37ff8d0) [V]: the flag, written when not its default
    // (veto no, emergency measures yes)
    b.effect("set_council_veto", |sx, e, _| {
        bool_key(sx, e, "council_veto", |x| Ok(is_text(&define(x, "DEFAULT_COUNCIL_VETO", Define::Text("no".into()))?, "yes")))
    });
    b.effect("set_council_emergency_measures", |sx, e, _| {
        bool_key(sx, e, "council_emergency_measures", |x| {
            Ok(!is_text(&define(x, "DEFAULT_COUNCIL_EMERGENCY_MEASURES", Define::Text("yes".into()))?, "no"))
        })
    });
    // set_emperor_can_change_council_members = yes|no (CSetEmperorCanChangeCouncilMembersEffect
    // 0x3800e70) [V]: the flag (saved only with a galactic empire: kept in world.meta's block
    // regardless [I])
    b.effect("set_emperor_can_change_council_members", |sx, e, _| {
        bool_key(sx, e, "emperor_can_change_council_members", |_| Ok(false))
    });
    b.effect("add_imperial_authority", add_imperial_authority);
    b.effect("set_free_migration", set_free_migration);
}

// ---------------------------------------------------------------------------------------------
// the community's block

/// the block's key order (WriteMembers) [V]: a new key goes before the first later one present
const ORDER: [&str; 32] = [
    "leader", "members", "council", "permanent_council", "proposed", "passed", "failed", "emissaries", "focus",
    "voting", "last", "vote_length", "days", "cooldown", "election", "custodian_term", "community_formed",
    "council_established", "category_timers", "type_timers", "veto_timers", "emergency_measure_timers",
    "council_positions", "council_veto", "council_emergency_measures", "empire", "imperial_authority",
    "emperor_can_change_council_members", "could_end_senate_session", "ship_design_collection",
    "galactic_defense_force", "emergency_fund",
];

fn rank(key: &str) -> f64 {
    ORDER.iter().position(|k| *k == key).map_or(1e9, |i| (i + 1) as f64)
}

/// The Lua's `gc()`, `get` and `put` for a `world.meta.galactic_community` that is no store block
/// (empire_council.lua's own code).
const LUA_GC: &str = r#"
local RANK = {}
for i, k in ipairs({ "leader", "members", "council", "permanent_council", "proposed", "passed", "failed", "emissaries",
    "focus", "voting", "last", "vote_length", "days", "cooldown", "election", "custodian_term", "community_formed",
    "council_established", "category_timers", "type_timers", "veto_timers", "emergency_measure_timers",
    "council_positions", "council_veto", "council_emergency_measures", "empire", "imperial_authority",
    "emperor_can_change_council_members", "could_end_senate_session", "ship_design_collection",
    "galactic_defense_force", "emergency_fund" }) do RANK[k] = i end
return function(H, op, key, value)
    local world = H.world
    local function gc()
        local b = world.meta.galactic_community
        if type(b) ~= "table" then
            b = {}
            world.meta.galactic_community = b
        end
        return b
    end
    if op == "get" then return H.field(gc(), key) end
    if op == "list" then
        local out = {}
        for _, v in ipairs(world.list(H.field(gc(), key))) do out[#out + 1] = tonumber(v) end
        return out
    end
    if op == "list_value" then
        local b = {}
        for _, id in ipairs(value) do b[#b + 1] = { text = tostring(id) } end
        value = b
    end
    local b = gc()
    local en, i = world.entry(b, key)
    if value == nil then
        if en then world.remove_entry(b, en) end
        return
    end
    if en then
        world.remove_entry(b, en)
        world.insert(b, i, key, value)
        return
    end
    local r = RANK[key] or 1e9
    for j, x in ipairs(b) do
        if x.op and x.key and (RANK[x.key.text] or 1e9) > r then
            world.insert(b, j, key, value)
            return
        end
    end
    world.insert(b, #b + 1, key, value)
end
"#;

/// A value written into the block.
enum Put<'a> {
    Nil,
    Num(f64),
    Text(&'a str),
    /// `key = { 0 12 }` (written only when not empty: empty is Nil)
    List(&'a [f64]),
}

/// A value read from the block (`field(gc(), key)`).
#[allow(dead_code)]
enum Got {
    Nil,
    Num(f64),
    Text(String),
    Block(Option<Block>),
}

/// The community's block, or None when `world.meta.galactic_community` is not a store block.
fn gc(x: &Ex) -> R<Option<Block>> {
    x.meta_block("galactic_community")
}

fn lua_gc(x: &Ex) -> R<Function> {
    x.sx.lua_fn("empire.council_gc", LUA_GC)
}

/// empire B's helpers (`H`), which the Lua path reads `world` and `field` from
fn helpers(x: &Ex) -> R<Lv> {
    Ok(x.sx.lua()?.named_registry_value::<Lv>(super::H_KEY)?)
}

fn get(x: &Ex, key: &str) -> R<Got> {
    match gc(x)? {
        Some(b) => Ok(match x.w.field(b, key) {
            None => Got::Nil,
            Some(W::Num(n)) => Got::Num(n),
            Some(W::Text(t)) => match x.w.num_of(t) {
                // (world.field gives a number when the text reads as one)
                Some(n) => Got::Num(n),
                None => Got::Text(x.w.str(t).into_owned()),
            },
            Some(W::Block(b)) => Got::Block(Some(b)),
        }),
        None => {
            let v: Lv = lua_gc(x)?.call((helpers(x)?, "get", key))?;
            Ok(match &v {
                Lv::Nil => Got::Nil,
                Lv::Number(n) => Got::Num(*n),
                Lv::Integer(i) => Got::Num(*i as f64),
                Lv::String(s) => Got::Text(s.to_string_lossy().to_string()),
                other => Got::Block(x.block_of(other)?),
            })
        }
    }
}

/// `tonumber(get(key))`
fn get_num(x: &Ex, key: &str) -> R<Option<f64>> {
    Ok(match get(x, key)? {
        Got::Num(n) => Some(n),
        Got::Text(t) => crate::world::lua_tonumber(t.as_bytes()),
        _ => None,
    })
}

/// the id lists (`members = { 0 12 }`, written when not empty), in order
fn list(x: &Ex, key: &str) -> R<Vec<f64>> {
    match gc(x)? {
        Some(b) => {
            let v = x.w.field(b, key);
            Ok(x.list_of(v).iter().filter_map(|t| crate::world::lua_tonumber(t.as_bytes())).collect())
        }
        None => super::ids_of(&lua_gc(x)?.call::<Lv>((helpers(x)?, "list", key))?),
    }
}

fn put(x: &Ex, key: &str, v: Put) -> R<()> {
    let Some(b) = gc(x)? else {
        let f = lua_gc(x)?;
        let h = helpers(x)?;
        return match v {
            Put::Nil => f.call((h, "put", key, Lv::Nil)),
            Put::Num(n) => f.call((h, "put", key, n)),
            Put::Text(t) => f.call((h, "put", key, t)),
            Put::List(ids) => f.call((h, "list_value", key, ids.to_vec())),
        };
    };
    let w = &x.w;
    let en = w.find_entry(b, key);
    let pos = match (en, &v) {
        (Some(e), Put::Nil) => {
            w.remove_entry(b, e);
            return Ok(());
        }
        (None, Put::Nil) => return Ok(()),
        (Some(e), _) => {
            let i = w.position(b, e);
            w.remove_entry(b, e);
            i
        }
        (None, _) => {
            let r = rank(key);
            let mut at = w.count(b) + 1;
            for (j, i) in w.entries(b).enumerate() {
                if let Some(k) = w.key_of(i) {
                    if rank(&w.str(k)) > r {
                        at = j as u32 + 1;
                        break;
                    }
                }
            }
            at
        }
    };
    match v {
        Put::Nil => {}
        Put::Num(n) => {
            w.insert(b, pos, key, Token::Num(n), false)?;
        }
        Put::Text(t) => {
            w.insert(b, pos, key, Token::Text(t), false)?;
        }
        Put::List(ids) => {
            let child = w.new_block(ids.len() as u32).map_err(crate::world::Error::from)?;
            for id in ids {
                w.push_text(child, &lua_tostring(*id), false)?;
            }
            w.build_index(child).map_err(crate::world::Error::from)?;
            w.insert_child(b, pos, key, child)?;
        }
    }
    Ok(())
}

fn write_list(x: &Ex, key: &str, ids: &[f64]) -> R<()> {
    if ids.is_empty() {
        put(x, key, Put::Nil)
    } else {
        put(x, key, Put::List(ids))
    }
}

fn remove_first(ids: &mut Vec<f64>, id: f64) -> bool {
    match ids.iter().position(|&x| x == id) {
        Some(i) => {
            ids.remove(i);
            true
        }
        None => false,
    }
}

/// the flags word (+0x33c) [V]: veto (default no), emergency measures (default yes), empire, the
/// emperor's say over the members
fn flag(x: &Ex, key: &str, default: bool) -> R<bool> {
    Ok(match get(x, key)? {
        Got::Nil => default,
        Got::Text(t) => t == "yes",
        _ => false,
    })
}

// ---------------------------------------------------------------------------------------------
// what the effects share

fn wrote(sx: &Sx) -> R<()> {
    let n = crate::script::core::num(&sx.stats.raw_get::<Lv>("script")?)?;
    sx.stats.raw_set("script", n + 1.0)
}

/// the council's own `yes(e)`: `yes` only
fn yes(e: &Stmt) -> bool {
    e.value.text() == Some("yes")
}

/// `define(group, key, default)` (H.define: `tonumber(v) or v`, or the default)
fn define(x: &Ex, key: &str, default: Define) -> R<Define> {
    Ok(x.define("NGameplay", key)?.unwrap_or(default))
}

fn is_text(d: &Define, s: &str) -> bool {
    matches!(d, Define::Text(t) if t == s)
}

/// a define in arithmetic or a comparison with a number (a text there raises, as the Lua's)
fn dnum(d: &Define) -> R<f64> {
    match d {
        Define::Num(n) => Ok(*n),
        Define::Text(_) => err("attempt to perform arithmetic on a string value"),
    }
}

fn add(d: &Define, n: f64) -> R<f64> {
    Ok(dnum(d)? + n)
}

/// `num("council_positions", define("NGameplay", "DEFAULT_COUNCIL_SIZE", 0))`
fn council_size(x: &Ex) -> R<Define> {
    let default = define(x, "DEFAULT_COUNCIL_SIZE", Define::Num(0.0))?;
    Ok(get_num(x, "council_positions")?.map_or(default, Define::Num))
}

/// "y.mm.dd" of today
fn today_text(x: &Ex) -> R<String> {
    let d = x.now_days()?;
    let y = (d / 360.0).floor();
    let r = d - y * 360.0;
    let m = (r / 30.0).floor() + 1.0;
    let day = r - (r / 30.0).floor() * 30.0 + 1.0;
    Ok(format!("{}.{:02}.{:02}", y as i64, m as i64, day as i64))
}

/// `eval.rand()`: one global draw
fn rand(sx: &Sx) -> R<Lv> {
    let f: Function = sx.m.get("rand")?;
    Ok(f.call(())?)
}

/// an on_action of the community: one global draw seeds its scope, this = the country [V]
fn fire(x: &Ex, name: &str, cid: f64, seed: Lv) -> R<()> {
    let f = x.sx.lua_fn(
        "empire.council_fire",
        "local SR = require('engine.script.scope_random') \
         return function(name, sc, seed) pcall(require('simscript.events').on_action, name, sc, nil, SR.new(seed)) end",
    )?;
    f.call((name, x.country_value(Some(cid))?, seed))
}

fn dlc(sx: &Sx) -> R<bool> {
    let Some(f) = sx.e_fn("has_dlc")? else { return Ok(true) };
    if truthy(&f.call::<Lv>("Federations")?) {
        return Ok(true);
    }
    Ok(truthy(&f.call::<Lv>("Nemesis")?))
}

fn rule(x: &Ex, name: &str, cid: f64) -> R<bool> {
    let none = x.sx.scope_value(&Some(crate::script::scope::Scope::NONE));
    x.rule(name, x.country_value(Some(cid))?, none)
}

/// CGalacticCommunity::AddMember (0x25d9400) [V]: the rule (can_be_part_of_galactic_empire with an
/// empire, else ..._community); a member already: nothing; one global draw; the first member of a
/// community never formed: community_formed today, on_galactic_community_formed; appended;
/// on_add_community_member. [I: EstablishCommunications with each member, the notifications and
/// the defense force owner's designs not modelled]
fn add_member(x: &Ex, cid: f64) -> R<bool> {
    let name = if flag(x, "empire", false)? { "can_be_part_of_galactic_empire" } else { "can_be_part_of_galactic_community" };
    if !rule(x, name, cid)? {
        return Ok(false);
    }
    let members = list(x, "members")?;
    if members.contains(&cid) {
        return Ok(true);
    }
    let s = rand(x.sx)?;
    if members.is_empty() && matches!(get(x, "community_formed")?, Got::Nil) {
        let t = format!("\"{}\"", today_text(x)?);
        put(x, "community_formed", Put::Text(&t))?;
        fire(x, "on_galactic_community_formed", cid, s.clone())?;
    }
    let mut members = list(x, "members")?;
    members.push(cid);
    write_list(x, "members", &members)?;
    fire(x, "on_add_community_member", cid, s)?;
    Ok(true)
}

/// CGalacticCommunity::AddToCouncil (0x25d5340) [V]: Federations or Nemesis, the rule
/// can_be_part_of_galactic_council, AddMember; on the council already: nothing; one global draw;
/// the first councillor of a council never established: council_established today and
/// on_galactic_council_established (before the seat); appended (no size check); on_add_to_council
fn add_to_council(x: &Ex, cid: f64) -> R<bool> {
    if !dlc(x.sx)? || !rule(x, "can_be_part_of_galactic_council", cid)? {
        return Ok(false);
    }
    if !add_member(x, cid)? {
        return Ok(false);
    }
    let council = list(x, "council")?;
    if council.contains(&cid) {
        return Ok(true);
    }
    let s = rand(x.sx)?;
    if council.is_empty() && matches!(get(x, "council_established")?, Got::Nil) {
        let t = format!("\"{}\"", today_text(x)?);
        put(x, "council_established", Put::Text(&t))?;
        fire(x, "on_galactic_council_established", cid, s.clone())?;
    }
    let mut council = list(x, "council")?;
    council.push(cid);
    write_list(x, "council", &council)?;
    fire(x, "on_add_to_council", cid, s)?;
    Ok(true)
}

/// `ctx.this.id` when it is a country that exists
fn country_of(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let this = x.this(ctx)?;
    let id = x.id_if(&this, "country");
    Ok(id.filter(|_| x.obj("country", id).is_some()))
}

// ---------------------------------------------------------------------------------------------
// the effects

/// add_to_galactic_council = yes (CAddToGalacticCouncilEffect 0x37feba0) [V]
fn add_to_galactic_council(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = country_of(&x, ctx)? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    if add_to_council(&x, cid)? {
        wrote(sx)?;
    }
    Ok(())
}

/// remove_from_galactic_council = yes (CRemoveFromGalacticCouncilEffect 0x37fee20 →
/// RemoveFromCouncil 0x25d4e80) [V]: out of the council and the permanent seats (still a member);
/// always one global draw and on_remove_from_council
fn remove_from_galactic_council(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = country_of(&x, ctx)? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    let mut council = list(&x, "council")?;
    let mut perm = list(&x, "permanent_council")?;
    if remove_first(&mut council, cid) {
        write_list(&x, "council", &council)?;
    }
    if remove_first(&mut perm, cid) {
        write_list(&x, "permanent_council", &perm)?;
    }
    let s = rand(sx)?;
    fire(&x, "on_remove_from_council", cid, s)?;
    wrote(sx)
}

/// add_permanent_councillor = yes (CAddPermanentCouncillorEffect 0x3800600 →
/// AddPermanentCouncillor 0x25dd710) [V]: the permanent seats filling the council's size: nothing;
/// AddToCouncil, then appended to permanent_council
fn add_permanent_councillor(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = country_of(&x, ctx)? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    let perm = list(&x, "permanent_council")?;
    let size = match council_size(&x)? {
        Define::Num(n) => n,
        Define::Text(_) => return err("attempt to compare number with string"),
    };
    if perm.len() as f64 >= size {
        return Ok(());
    }
    if !add_to_council(&x, cid)? {
        return Ok(());
    }
    let mut perm = list(&x, "permanent_council")?;
    if !perm.contains(&cid) {
        perm.push(cid);
        write_list(&x, "permanent_council", &perm)?;
    }
    wrote(sx)
}

/// remove_permanent_councillor = yes (CRemovePermanentCouncillorEffect 0x3800880) [V]: out of the
/// permanent seats only
fn remove_permanent_councillor(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = country_of(&x, ctx)? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    let mut perm = list(&x, "permanent_council")?;
    if remove_first(&mut perm, cid) {
        write_list(&x, "permanent_council", &perm)?;
        wrote(sx)?;
    }
    Ok(())
}

/// CGalacticCommunity::SetNumCouncilPositions (0x25dd330) [V]: below 0: 0; a size over 0 with no
/// DLC or from 0: election = COUNCIL_ELECTION_SOON_CUTOFF; no upper bound, no seat emptied;
/// council_positions written when not DEFAULT_COUNCIL_SIZE
fn set_size(x: &Ex, mut n: f64) -> R<()> {
    let default = define(x, "DEFAULT_COUNCIL_SIZE", Define::Num(0.0))?;
    let old = get_num(x, "council_positions")?.map_or(default.clone(), Define::Num);
    if n < 0.0 {
        n = 0.0;
    } else if n != 0.0 && (!dlc(x.sx)? || matches!(old, Define::Num(o) if o == 0.0)) {
        match define(x, "COUNCIL_ELECTION_SOON_CUTOFF", Define::Num(180.0))? {
            Define::Num(v) => put(x, "election", Put::Num(v))?,
            Define::Text(t) => put(x, "election", Put::Text(&t))?,
        }
    }
    let same = matches!(default, Define::Num(d) if d == n);
    put(x, "council_positions", if same { Put::Nil } else { Put::Num(n) })?;
    wrote(x.sx)
}

/// set_council_size = <int> (CSetCouncilSizeEffect 0x37ff0a0; increase_council_size = yes
/// 0x37ff260, decrease_council_size = yes 0x37ff4c0) [V]: any scope
fn set_council_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let v = x.value(e, ctx)?;
    set_size(&x, if v < 0.0 { -(-v).floor() } else { v.floor() })
}

fn bool_key(sx: &Sx, e: &Stmt, key: &str, default: fn(&Ex) -> R<bool>) -> R<()> {
    let x = Ex::new(sx)?;
    let v = match e.value.text() {
        Some(v @ ("yes" | "no")) => v,
        _ => return Ok(()),
    };
    let on = v == "yes";
    put(&x, key, if on != default(&x)? { Put::Text(v) } else { Put::Nil })?;
    wrote(sx)
}

/// add_imperial_authority = <value> (CAddImperialAuthorityEffect 0x3800b00 → AddImperialAuthority
/// 0x25d5820) [V]: clamped to [0, GALACTIC_EMPIRE_MAX_AUTHORITY]; no empire check (saved only with
/// one)
fn add_imperial_authority(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let v = x.value(e, ctx)?;
    let max = dnum(&define(&x, "GALACTIC_EMPIRE_MAX_AUTHORITY", Define::Num(200.0))?)?;
    let cur = get_num(&x, "imperial_authority")?.unwrap_or(0.0) + v;
    let ia = 0f64.max(max.min(cur));
    put(&x, "imperial_authority", Put::Num((ia * 100000.0 + 0.5).floor() / 100000.0))?;
    wrote(sx)
}

/// the pacts the federation's settings cover: the setting, the relation key and (free migration)
/// its slot in diplo_action_dates (`pairs` in the Lua: each setting takes out its own key, so the
/// order changes nothing)
const PACTS: [(&str, &str, usize); 4] = [
    ("free_migration", "migration_access", 4),
    ("commercial_pact", "commercial_pact", 0),
    ("research_agreement", "research_agreement", 0),
    ("waystation_pact", "waystation_pact", 0),
];

/// a's relation towards b (relations_manager.relation with country = b)
fn relation(x: &Ex, a: f64, b: f64) -> Option<Block> {
    let c = x.obj("country", Some(a));
    let rm = x.fblock(c, "relations_manager")?;
    x.w.fields(rm, "relation").into_iter().filter_map(|i| x.w.block_of(i)).find(|&r| x.fnum(Some(r), "country") == Some(b))
}

/// set_free_migration = yes|no (CSetFreeMigrationEffect 0x37f86c0 → CFederationProgression::
/// SetSetting(3) 0x25ac070) [V]: a federation's federation_progression.free_migration (the law not
/// changed); yes: ClearRedundantManualPacts: every pair of members, both ways, loses the manual
/// pacts its settings now cover (commercial_pact, research_agreement, waystation_pact,
/// free_migration: `migration_access` and its diplo_action_dates slot) [I: the other pacts'
/// relation keys]. Another scope: nothing (the game reads the null federation)
fn set_free_migration(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    if !x.is(&this, "federation") {
        return Ok(());
    }
    let v = match e.value.text() {
        Some(v @ ("yes" | "no")) => v,
        _ => return Ok(()),
    };
    let Some(f) = x.obj("federation", x.nid(&this)) else { return Ok(()) };
    let w = &x.w;
    let prog = w.child(f, "federation_progression")?;
    w.set(prog, "free_migration", Token::Text(v)).map_err(crate::world::Error::from)?;
    if v == "yes" {
        let members = x.list_ids(Some(f), "members");
        for i in 0..members.len() {
            for j in i + 1..members.len() {
                for (a, b) in [(members[i], members[j]), (members[j], members[i])] {
                    let Some(r) = relation(&x, a, b) else { continue };
                    for (setting, key, slot) in PACTS {
                        if !x.fis(Some(prog), setting, "yes") {
                            continue;
                        }
                        let Some(en) = w.find_entry(r, key) else { continue };
                        w.remove_entry(r, en);
                        if slot == 0 {
                            continue;
                        }
                        let Some(dates) = x.fblock(Some(r), "diplo_action_dates") else { continue };
                        let mut k = 0;
                        for idx in w.entries(dates) {
                            if w.key_of(idx).is_none() && w.text(idx).is_some() {
                                k += 1;
                                if k == slot {
                                    w.set_entry_text(idx, "\"-5070.07.21\"")?;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    wrote(sx)
}

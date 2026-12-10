//! `simscript/handlers/diplomacy_espionage.lua`: spy networks, espionage operations and assets
//! (docs/script_diplomacy.md).
//!
//! A spy network is the save's `spy_networks = { <id> = { owner target power stored_assets
//! active_operations timed_modifiers formed variables flags leader } }` (CSpyNetwork::WriteMembers
//! 0x2017040 [V]); an operation `espionage_operations = { operations = { <id> = { target
//! spy_network type completed index log last_roll days_left difficulty info events assigned_assets
//! timed_modifiers timed_stage_modifiers flags auto_accept variables locked } } }`
//! (CEspionageOperation 0x25173d0 [V]); an asset `espionage_assets = { <id> = { type species_ref
//! variables flags } }` (CEspionageAsset 0x2512ec0 [V]). An operation's type is
//! common/espionage_operation_types (`categories`, `stages`, `spy_power_cost`, `stage = {
//! difficulty event }`).

use mlua::{Table, Value};

use super::common::*;
use crate::script::core::{err, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::{Id, Scope};
use crate::script::tree::Stmt;
use crate::world::{lua_tonumber, lua_tostring, Block};

/// the scope's object of a kind (a scope of that kind only), its id and block
fn scoped(sx: &Sx, ctx: &Ctx, kind: &str) -> R<Option<(f64, Block)>> {
    let sc = sx.this(ctx)?;
    let Some(id) = id_if(sx, sc.as_ref(), kind) else { return Ok(None) };
    Ok(object(sx, kind, id)?.map(|b| (id, b)))
}

fn network(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    Ok(scoped(sx, ctx, "spy_network")?.map(|x| x.1))
}

fn operation(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    Ok(scoped(sx, ctx, "espionage_operation")?.map(|x| x.1))
}

fn find(sx: &Sx, kind: &str, id: Option<f64>) -> R<Option<Block>> {
    match id {
        Some(id) => object(sx, kind, id),
        None => Ok(None),
    }
}

/// `D.id_list(world.field(obj, key))`
fn id_list(sx: &Sx, obj: Option<Block>, key: &str) -> R<Vec<f64>> {
    let w = sx.world()?;
    Ok(ids(sx, fblock(&w, obj, key))?)
}

/// `D.id_list(list)`
fn ids(sx: &Sx, list: Option<Block>) -> R<Vec<f64>> {
    let w = sx.world()?;
    Ok(list_nums(&w, list).into_iter().filter(|&x| x != NO_ID).collect())
}

/// `D.ref(world.field(obj, key))`
fn fref(sx: &Sx, obj: Option<Block>, key: &str) -> R<Option<f64>> {
    let w = sx.world()?;
    Ok(dref(&w, fld(&w, obj, key)))
}

/// `H.num(world.field(obj, key))`
fn num(sx: &Sx, obj: Block, key: &str) -> R<f64> {
    Ok(fnum(&*sx.world()?, Some(obj), key).unwrap_or(0.0))
}

/// `tostring(world.field(obj, key) or ""):gsub('"', "")`
fn name_of(sx: &Sx, obj: Block, key: &str) -> R<String> {
    let w = sx.world()?;
    Ok(tostr(&w, w.field(obj, key)).unwrap_or_default().replace('"', ""))
}

fn op_def(sx: &Sx, o: Block) -> R<Option<Table>> {
    let t = name_of(sx, o, "type")?;
    def(sx, "common/espionage_operation_types", Some(&t))
}

fn asset_type(sx: &Sx, id: f64) -> R<Option<String>> {
    match object(sx, "espionage_asset", id)? {
        Some(a) => Ok(Some(name_of(sx, a, "type")?)),
        None => Ok(None),
    }
}

/// the network or operation scope's asset list (stored_assets / assigned_assets)
fn asset_list(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    let (obj, key) = match network(sx, ctx)? {
        Some(n) => (n, "stored_assets"),
        None => match operation(sx, ctx)? {
            Some(o) => (o, "assigned_assets"),
            None => return Ok(None),
        },
    };
    Ok(fblock(&*sx.world()?, Some(obj), key))
}

/// the first asset of a type in a list (GetAssetOfType)
fn asset_of_type(sx: &Sx, list: Option<Block>, t: &str) -> R<Option<f64>> {
    for id in ids(sx, list)? {
        if asset_type(sx, id)?.as_deref() == Some(t) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn network_of_op(sx: &Sx, o: Block) -> R<(Option<f64>, Option<Block>)> {
    let nid = fref(sx, Some(o), "spy_network")?;
    Ok((nid, find(sx, "spy_network", nid)?))
}

// ---------------------------------------------------------------------------------------------
// networks

/// the network's level (its `power`, CSpyNetwork::GetCurrentSpyPower)
fn level(sx: &Sx, n: Block) -> R<f64> {
    num(sx, n, "power")
}

/// its maximum level (SPY_NETWORK_LEVELS; the encryption against decryption term [I: the
/// countries' encryption and decryption are modifier totals not read here, so 0]), at most
/// SPY_NETWORK_MAX_LEVELS
fn max_level(sx: &Sx) -> R<f64> {
    let levels = define(sx, "NGameplay", "SPY_NETWORK_LEVELS", 50.0)?;
    Ok(levels.min(define(sx, "NGameplay", "SPY_NETWORK_MAX_LEVELS", 100.0)?))
}

/// the spy power its running operations take (their types' spy_power_cost) [I:
/// CalcAvailableSpyPower]
fn used_power(sx: &Sx, n: Block) -> R<f64> {
    let mut used = 0.0;
    for oid in id_list(sx, Some(n), "active_operations")? {
        let Some(o) = object(sx, "espionage_operation", oid)? else { continue };
        let Some(d) = op_def(sx, o)? else { continue };
        if let Some(b) = def_block(sx, &d)? {
            used += dtext(&b, "spy_power_cost").and_then(|t| lua_tonumber(t.as_bytes())).unwrap_or(0.0);
        }
    }
    Ok(used)
}

/// add_spy_network_level = <n> (CAddSpyNetworkLevelEffect 0x37f6f70 -> AddNetworkLevel): the
/// level within 0..SPY_NETWORK_MAX_POWER [I: the bound]
fn add_spy_network_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(n) = network(sx, ctx)? else { return Ok(()) };
    let v = value(sx, e, ctx)?.floor();
    sx.sync()?;
    let max = define(sx, "NGameplay", "SPY_NETWORK_MAX_POWER", 100.0)?;
    let p = (level(sx, n)? + v).min(max).max(0.0);
    set_num(&*sx.world()?, n, "power", p)?;
    script_write(sx)
}

/// a number of the scope's network
fn of_network(sx: &Sx, ctx: &Ctx, f: impl FnOnce(&Sx, Block) -> R<f64>) -> R<Option<f64>> {
    match network(sx, ctx)? {
        Some(n) => Ok(Some(f(sx, n)?)),
        None => Ok(None),
    }
}

/// has_spy_power / has_spynetwork_value / is_spynetwork_level
fn spy_level(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_network(sx, ctx, level)
}

fn spy_max_level(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_network(sx, ctx, |sx, _| max_level(sx))
}

/// has_available_spy_power <op> n (CHasAvailableSpyPowerTrigger 0x3c18ec0)
fn available_spy_power(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_network(sx, ctx, |sx, n| Ok(level(sx, n)? - used_power(sx, n)?))
}

/// a network of country `us` for which `f` holds
fn any_network(sx: &Sx, us: f64, f: impl Fn(&Sx, Block) -> R<bool>) -> R<bool> {
    for id in all(sx, "spy_network")?.into_iter().map(f64::from) {
        if let Some(n) = object(sx, "spy_network", id)? {
            if fref(sx, Some(n), "owner")? == Some(us) && f(sx, n)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// has_spynetwork = yes/no: a network of the country's with a level above 0
fn has_spynetwork(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let r = match this_country(sx, ctx)? {
        Some(us) => any_network(sx, us, |sx, n| Ok(level(sx, n)? > 0.0))?,
        None => false,
    };
    Ok(r == yes(e))
}

/// spynetwork (an operation's network, a spymaster envoy's: its location `type = spy_network`)
fn link_spynetwork(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(cur) = cur else { return err("attempt to index a nil value (a scope)") };
    let (kind, id) = parts(sx, cur);
    let Id::Num(id) = id else { return Ok(None) };
    let nid = match &*kind {
        "espionage_operation" => {
            let o = object(sx, "espionage_operation", id)?;
            fref(sx, o, "spy_network")?
        }
        "leader" => {
            let l = object(sx, "leader", id)?;
            let w = sx.world()?;
            let loc = fblock(&w, l, "location");
            if fstr(&w, loc, "type").as_deref() == Some("spy_network") {
                dref(&w, fld(&w, loc, "id"))
            } else {
                None
            }
        }
        _ => None,
    };
    match nid {
        Some(nid) if object(sx, "spy_network", nid)?.is_some() => Ok(Some(s(sx, "spy_network", nid)?)),
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// assets

/// create_espionage_asset = { type effect } (CCreateEspionageAssetEffect 0x37f5b00): a new asset
/// of the type (CGameState::CreateEspionageAsset) in the network's stored_assets; the effect runs
/// in its scope
fn create_espionage_asset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(n) = network(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(t) = param_text(&e.value, "type") else { return Ok(()) };
    if def(sx, "common/espionage_assets", Some(t))?.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let id = next_id(sx, "espionage_asset")?;
    let w = sx.world()?;
    let empty = Tree::new().build(&w)?;
    let a = w.create(store("espionage_asset"), id as u32, empty)?;
    set_quoted(&w, a, "type", t)?;
    list_add(&w, n, "stored_assets", id)?;
    script_write(sx)?;
    if let Some(x) = param(&e.value, "effect") {
        let c = sx.push(ctx, Some(s(sx, "espionage_asset", id)?));
        if let Some(b) = x.value.block() {
            // (a pcall in the Lua)
            let _ = sx.eval_effect(b, &c, &[]);
        }
    }
    Ok(())
}

/// destroy_espionage_asset = <type> (CDestroyEspionageAssetEffect 0x37f5dc0): the first asset of
/// the type in the network or operation, out of its list and killed
fn destroy_espionage_asset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(list) = asset_list(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text() else { return Ok(()) };
    let Some(id) = asset_of_type(sx, Some(list), t)? else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    w.remove_value(list, &lua_tostring(id));
    w.remove(store("espionage_asset"), id as u32)?;
    script_write(sx)
}

/// assign_espionage_asset = <type> (0x37f60f0): the operation's network's asset of the type moved
/// to the operation's assigned_assets
fn assign_espionage_asset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(o) = operation(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text() else { return Ok(()) };
    let (_, Some(n)) = network_of_op(sx, o)? else { return Ok(()) };
    let list = fblock(&*sx.world()?, Some(n), "stored_assets");
    let Some(id) = asset_of_type(sx, list, t)? else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    list_remove(&w, Some(n), "stored_assets", id);
    list_add(&w, o, "assigned_assets", id)?;
    script_write(sx)
}

/// unassign_espionage_asset (0x37f62f0) moves it back
fn unassign_espionage_asset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(o) = operation(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text() else { return Ok(()) };
    let list = fblock(&*sx.world()?, Some(o), "assigned_assets");
    let id = asset_of_type(sx, list, t)?;
    let (_, n) = network_of_op(sx, o)?;
    let (Some(id), Some(n)) = (id, n) else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    list_remove(&w, Some(o), "assigned_assets", id);
    list_add(&w, n, "stored_assets", id)?;
    script_write(sx)
}

/// has_espionage_asset = <type> (CHasEspionageAssetTrigger 0x3c18b00)
fn has_espionage_asset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(list) = asset_list(sx, ctx)? else { return Ok(false) };
    let Some(t) = e.value.text() else { return Ok(false) };
    Ok(asset_of_type(sx, Some(list), t)?.is_some())
}

/// num_espionage_assets <op> n (CNumEspionageAssetsTrigger 0x3c18ca0: GetAllAssets)
fn num_espionage_assets(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    if let Some(list) = asset_list(sx, ctx)? {
        return Ok(Some(ids(sx, Some(list))?.len() as f64));
    }
    let (kind, _) = this_parts(sx, ctx)?;
    Ok(matches!(&*kind, "spy_network" | "espionage_operation").then_some(0.0))
}

// ---------------------------------------------------------------------------------------------
// operations

/// add_espionage_information = <value> (CAddEspionageInformationEffect 0x37f6dc0): the current
/// stage's information (`info`) [I: the field]
fn add_espionage_information(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(o) = operation(sx, ctx)? else { return Ok(()) };
    let v = value(sx, e, ctx)?;
    sx.sync()?;
    let info = fixed(Some(num(sx, o, "info")? + v));
    set_num(&*sx.world()?, o, "info", info)?;
    script_write(sx)
}

/// what holds stage modifiers: an operation, or an astral rift (its `timed_stage_modifiers` [I])
fn stage_holder(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    if let Some(o) = operation(sx, ctx)? {
        return Ok(Some(o));
    }
    let (kind, id) = this_parts(sx, ctx)?;
    if &*kind == "astral_rift" {
        for name in ["astral_rifts", "astral_rift"] {
            if let Some(r) = find(sx, name, id)? {
                return Ok(Some(r));
            }
        }
    }
    Ok(None)
}

/// the holder's `timed_stage_modifiers = { items }`
fn stage_items(sx: &Sx, h: Block) -> R<Option<Block>> {
    let w = sx.world()?;
    let t = fblock(&w, Some(h), "timed_stage_modifiers");
    Ok(fblock(&w, t, "items"))
}

fn made_stage_items(sx: &Sx, h: Block) -> R<Block> {
    let w = sx.world()?;
    let t = w.child(h, "timed_stage_modifiers")?;
    Ok(w.child(t, "items")?)
}

/// add_stage_modifier = { modifier days } (CAddStageModifierEffect 0x3807e80): an operation's
/// `timed_stage_modifiers`, an astral rift's stage modifiers: `{ modifier days }` (-1: never
/// expires)
fn add_stage_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(h) = stage_holder(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(m) = param_text(&e.value, "modifier") else { return Ok(()) };
    let days = param_value(sx, &e.value, "days", ctx)?.unwrap_or(-1.0).floor();
    sx.sync()?;
    let w = sx.world()?;
    let item = Tree::new().quoted("modifier", m).num("days", days).build(&w)?;
    let items = made_stage_items(sx, h)?;
    w.push_block(items, item)?;
    script_write(sx)
}

fn remove_stage_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(h) = stage_holder(sx, ctx)? else { return Ok(()) };
    let Some(items) = stage_items(sx, h)? else { return Ok(()) };
    let Some(want) = e.value.text() else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    let entries: Vec<_> = w.entries(items).collect();
    for i in entries.into_iter().rev() {
        if w.key_of(i).is_some() {
            continue;
        }
        let Some(it) = w.block_of(i) else { continue };
        if name_of(sx, it, "modifier")? == want {
            w.remove_entry(items, i);
            return script_write(sx);
        }
    }
    Ok(())
}

fn has_stage_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(h) = stage_holder(sx, ctx)? else { return Ok(false) };
    let Some(items) = stage_items(sx, h)? else { return Ok(false) };
    let all = sx.world()?.blocks(items);
    for it in all {
        if Some(name_of(sx, it, "modifier")?.as_str()) == e.value.text() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// the stage's `event` fired (this = the operation [I])
const STAGE_EVENT_CHUNK: &str = r#"
local eval = ...
return function(stage, sc, from)
    local ev = require("engine.defs").field(stage, "event")
    local ok, events = pcall(require, "simscript.events")
    if ev and ok and events.fire then
        pcall(events.fire, ev, sc, eval.new_ctx(sc, from))
    end
end
"#;

/// finish_current_operation_stage = yes/no (CFinishCurrentOperationStageEffect 0x37f5700 ->
/// FinishCurrentStage): the next stage (`index` + 1), its information and roll reset; with yes the
/// stage's event fires (FireStageEvent); past the last stage the operation is completed
fn finish_current_operation_stage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((oid, o)) = scoped(sx, ctx, "espionage_operation")? else { return Ok(()) };
    sx.sync()?;
    let def_blk = match op_def(sx, o)? {
        Some(d) => def_block(sx, &d)?,
        None => None,
    };
    let idx = num(sx, o, "index")?;
    let stages: Vec<_> = def_blk.iter().flat_map(|b| b.stmts.iter()).filter(|x| &*x.key == "stage").collect();
    let cur = if idx >= 0.0 && idx == idx.floor() { stages.get(idx as usize).copied() } else { None };
    {
        let w = sx.world()?;
        set_num(&w, o, "index", idx + 1.0)?;
        set_num(&w, o, "info", 0.0)?;
        set_num(&w, o, "last_roll", 0.0)?;
        if idx + 1.0 >= stages.len() as f64 {
            set_text(&w, o, "completed", "yes")?;
        }
    }
    script_write(sx)?;
    if e.value.text() == Some("yes") {
        if let Some(stage) = cur.and_then(|x| x.value.block()) {
            let sc = sx.scope_value(&Some(s(sx, "espionage_operation", oid)?));
            let from = sx.scope_value(&sx.this(ctx)?);
            sx.lua_fn("diplomacy.stage_event", STAGE_EVENT_CHUNK)?.call::<()>((sx.lh(&stage.lua)?, sc, from))?;
        }
    }
    Ok(())
}

/// set_espionage_operation_progress_locked = yes/no (0x37f6010: the operation's +0x2e8, `locked`)
fn set_espionage_operation_progress_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(o) = operation(sx, ctx)? else { return Ok(()) };
    let Some(v @ ("yes" | "no")) = e.value.text() else { return Ok(()) };
    sx.sync()?;
    set_text(&*sx.world()?, o, "locked", v)?;
    script_write(sx)
}

/// destroy_espionage_operation = <event target> (CDestroyEspionageOperationEffect 0x37f6c20): the
/// operation's assets back to its network (ReturnAllAssetsTo), out of the network's
/// active_operations, the operation removed
fn destroy_espionage_operation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let sc = scope_of(sx, e.value.text(), ctx, e)?;
    let Some(oid) = id_if(sx, sc.as_ref(), "espionage_operation") else { return Ok(()) };
    let Some(o) = object(sx, "espionage_operation", oid)? else { return Ok(()) };
    sx.sync()?;
    let (_, n) = network_of_op(sx, o)?;
    let assets = id_list(sx, Some(o), "assigned_assets")?;
    let w = sx.world()?;
    if let Some(n) = n {
        for a in assets {
            list_add(&w, n, "stored_assets", a)?;
        }
        list_remove(&w, Some(n), "active_operations", oid);
    }
    w.remove(store("espionage_operation"), oid as u32)?;
    script_write(sx)
}

/// has_espionage_type = <type>
fn has_espionage_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(o) = operation(sx, ctx)? else { return Ok(false) };
    Ok(Some(name_of(sx, o, "type")?.as_str()) == e.value.text())
}

/// has_espionage_category = <category> (the type's `categories`)
fn has_espionage_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(o) = operation(sx, ctx)? else { return Ok(false) };
    let Some(d) = op_def(sx, o)? else { return Ok(false) };
    let Value::Table(cats) = def_value(sx, &d, "categories")? else { return Ok(false) };
    for x in cats.sequence_values::<Value>() {
        if let Value::Table(x) = x? {
            // (an entry without a text equals a value without one, as the Lua's nil == nil)
            if vstr(&x.raw_get::<Value>("text")?).as_deref() == e.value.text() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// a number of the scope's operation
fn of_operation(sx: &Sx, ctx: &Ctx, f: impl FnOnce(&Sx, Block) -> R<f64>) -> R<Option<f64>> {
    match operation(sx, ctx)? {
        Some(o) => Ok(Some(f(sx, o)?)),
        None => Ok(None),
    }
}

/// CalcOperationSkill (the network's level / 10 [I])
fn skill(sx: &Sx, o: Block) -> R<f64> {
    match network_of_op(sx, o)?.1 {
        Some(n) => Ok(level(sx, n)? / 10.0),
        None => Ok(0.0),
    }
}

/// the operation's numbers: chapter (index, +0x2e4), days to the next roll (days_left, +0x2c8),
/// difficulty, last roll; the score: the skill - the difficulty + the last roll (without it:
/// _no_die)
fn chapter(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| num(sx, o, "index"))
}

fn days_to_next_die_roll(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| num(sx, o, "days_left"))
}

fn difficulty(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| num(sx, o, "difficulty"))
}

fn last_die_result(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| num(sx, o, "last_roll"))
}

fn score(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| Ok(skill(sx, o)? - num(sx, o, "difficulty")? + num(sx, o, "last_roll")?))
}

fn score_no_die(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    of_operation(sx, ctx, |sx, o| Ok(skill(sx, o)? - num(sx, o, "difficulty")?))
}

/// is_running_espionage_operation = yes/no (0x3c19270): a network with active operations, a
/// country with a network that has one
fn is_running_espionage_operation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let running = |sx: &Sx, n: Block| -> R<bool> { Ok(!id_list(sx, Some(n), "active_operations")?.is_empty()) };
    let r = match network(sx, ctx)? {
        Some(n) => running(sx, n)?,
        None => match this_country(sx, ctx)? {
            Some(us) => any_network(sx, us, running)?,
            None => false,
        },
    };
    Ok(r == yes(e))
}

/// is_counter_espionage <op> n (CIsCounterEspionageTrigger 0x3c18a00 ->
/// CCountryEspionageManager::GetCounterIntelligenceValue) [I: a modifier total not in the save; 0]
fn is_counter_espionage(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    Ok(this_country(sx, ctx)?.map(|_| 0.0))
}

/// relative_encryption_decryption = { target value } (CRelativeEncryptionDecryptionTrigger
/// 0x3c195a0): the scope's encryption over the target's decryption [I: both modifier totals not in
/// the save; 1]
fn relative_encryption_decryption(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (kind, _) = this_parts(sx, ctx)?;
    if !matches!(&*kind, "country" | "spy_network" | "espionage_operation") {
        return Ok(false);
    }
    compare_value(sx, Some(1.0), e, ctx)
}

/// the assets of an operation / a network, or every asset
fn list_espionage_asset(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    if let Some(sc) = sc {
        let (kind, id) = parts(sx, sc);
        let key = match &*kind {
            "spy_network" => Some("stored_assets"),
            "espionage_operation" => Some("assigned_assets"),
            _ => None,
        };
        if let Some(key) = key {
            let o = match id {
                Id::Num(n) => object(sx, &kind, n)?,
                _ => None,
            };
            let list = id_list(sx, o, key)?;
            return scopes_of(sx, "espionage_asset", &list);
        }
    }
    let mut out = Vec::new();
    for id in all(sx, "espionage_asset")?.into_iter().map(f64::from) {
        if object(sx, "espionage_asset", id)?.is_some() {
            out.push(s(sx, "espionage_asset", id)?);
        }
    }
    Ok(out)
}

/// a country's (its networks'), a network's, every operation
fn list_espionage_operation(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let network_scope = sc.is_some_and(|s| kind_is(sx, s, "spy_network"));
    let country_scope = sc.is_some_and(|s| kind_is(sx, s, "country"));
    let me = sc.and_then(|s| num_id(sx, s));
    let mut out = Vec::new();
    for id in all(sx, "espionage_operation")?.into_iter().map(f64::from) {
        let Some(o) = object(sx, "espionage_operation", id)? else { continue };
        let (nid, n) = network_of_op(sx, o)?;
        let keep = if network_scope {
            nid == me
        } else if country_scope {
            n.is_some() && fref(sx, n, "owner")? == me
        } else {
            true
        };
        if keep {
            out.push(s(sx, "espionage_operation", id)?);
        }
    }
    Ok(out)
}

pub fn register(b: &mut Builder) {
    b.effect("add_spy_network_level", add_spy_network_level);
    num_trigger!(b, "has_spy_power", spy_level);
    num_trigger!(b, "has_spynetwork_value", spy_level);
    num_trigger!(b, "is_spynetwork_level", spy_level);
    num_trigger!(b, "is_spynetwork_max_level", spy_max_level);
    num_trigger!(b, "has_available_spy_power", available_spy_power);
    b.trigger("has_spynetwork", has_spynetwork);
    b.link("spynetwork", link_spynetwork);
    b.effect("create_espionage_asset", create_espionage_asset);
    b.effect("destroy_espionage_asset", destroy_espionage_asset);
    b.effect("assign_espionage_asset", assign_espionage_asset);
    b.effect("unassign_espionage_asset", unassign_espionage_asset);
    b.trigger("has_espionage_asset", has_espionage_asset);
    num_trigger!(b, "num_espionage_assets", num_espionage_assets);
    b.effect("add_espionage_information", add_espionage_information);
    b.effect("add_stage_modifier", add_stage_modifier);
    b.effect("remove_stage_modifier", remove_stage_modifier);
    b.trigger("has_stage_modifier", has_stage_modifier);
    b.effect("finish_current_operation_stage", finish_current_operation_stage);
    b.effect("set_espionage_operation_progress_locked", set_espionage_operation_progress_locked);
    b.effect("destroy_espionage_operation", destroy_espionage_operation);
    b.trigger("has_espionage_type", has_espionage_type);
    b.trigger("has_espionage_category", has_espionage_category);
    num_trigger!(b, "is_espionage_operation_chapter", chapter);
    num_trigger!(b, "is_espionage_operation_days_to_next_die_roll", days_to_next_die_roll);
    num_trigger!(b, "is_espionage_operation_difficulty", difficulty);
    num_trigger!(b, "is_espionage_operation_last_die_result", last_die_result);
    num_trigger!(b, "is_espionage_operation_score", score);
    num_trigger!(b, "is_espionage_operation_score_no_die", score_no_die);
    b.trigger("is_running_espionage_operation", is_running_espionage_operation);
    num_trigger!(b, "is_counter_espionage", is_counter_espionage);
    b.trigger("relative_encryption_decryption", relative_encryption_decryption);
    b.list("espionage_asset", list_espionage_asset);
    b.list("espionage_operation", list_espionage_operation);
}

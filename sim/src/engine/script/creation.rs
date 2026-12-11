//! `engine.script.creation` in Rust: the engine side of the script effects that create or change
//! things (simscript/handlers/creation.lua queues them; docs/script_creation.md has each effect's
//! semantics from the GOG 4.5.2 build). Each applier is registered in engine.systems.effects under
//! the queued effect's type and applied at the barrier (E.flush) to the world in the save's form.
//!
//!   local creation = require("engine.script.creation")
//!   creation.stats, creation.report()
//!
//! Appliers (t is the queued effect, t.kind/t.id its scope): deposits (add_deposit,
//! remove_deposit, clear_deposits), add_monthly_resource_mult, timed modifiers, opinion modifiers,
//! change_pc, set_surveyed, add_timeline_event, event chains and special projects,
//! set_site_progress_locked, add_experience.
//!
//! The module stays a Lua table: `stats`, `errors`, `defer`, `modifiers_changed`, `last_mult` and
//! `modifier_updates` are its fields, which other Lua reads and writes; the functions read them at
//! call time. Blocks are read and written as the Lua did: entries by position (the views ipairs
//! gives), writes through engine.world's writers, a block built here kept as the Lua table the
//! writers were given.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, err, one, En, Lw, C, R, V};
use super::objects::truthy;
use super::scope_random::lua_mod;

const FP: f64 = 100000.0;

/// toward zero
pub fn trunc(x: f64) -> f64 {
    if x < 0.0 {
        -(-x).floor()
    } else {
        x.floor()
    }
}

/// a value as the game reads or stores it: the nearest fixed-point step (`tonumber(v) or 0`)
fn fp(v: &V) -> f64 {
    (v.num().unwrap_or(0.0) * FP + 0.5).floor()
}

/// CFixedPoint::operator*: the product of two raw values, truncated toward zero
pub fn fmul(a: f64, b: f64) -> f64 {
    trunc(a * b / FP)
}

/// `"%d.%02d.%02d"` of a day count
fn date_text(day: f64) -> String {
    let y = (day / 360.0).floor();
    let r = day - y * 360.0;
    format!("{}.{:02}.{:02}", y as i64, ((r / 30.0).floor() + 1.0) as i64, (lua_mod(r, 30.0) + 1.0) as i64)
}

/// a number of the effect (`t.x`), for arithmetic: an error when it is not one, as the Lua's
fn num(v: &V, what: &str) -> R<f64> {
    super::objects::need_num(v, what)
}

/// `tonumber(x) == v` of an id compared with a value as the Lua compares it (a string never
/// equals a number)
fn same_num(x: Option<f64>, v: &V) -> bool {
    match (x, v) {
        (Some(a), V::Num(b)) => a == *b,
        _ => false,
    }
}

/// `defs.get(folder, name)` with the name as it is
fn defget(c: &C, folder: &str, name: &V) -> R<Option<Table>> {
    match name {
        V::Str(s) => c.def(folder, s),
        other => {
            let defs = c.require("engine.defs")?;
            let get: Function = defs.get("get")?;
            Ok(match get.call::<Value>((folder, c.lv(other)?))? {
                Value::Table(t) => Some(t),
                _ => None,
            })
        }
    }
}

fn block_of(c: &C, d: &Table) -> R<V> {
    Ok(c.v(d.get::<Value>("block")?))
}

/// `t[key]` as a value
fn tv(c: &C, t: &Table, key: &str) -> R<V> {
    Ok(c.v(t.get::<Value>(key)?))
}

fn tostring(c: &C, v: Value) -> R<String> {
    let f: Function = c.lua.globals().get("tostring")?;
    let s: mlua::String = f.call(v)?;
    Ok(s.to_string_lossy().to_string())
}

/// a definition block is a static modifier with entries (`e.op and e.key`)
fn nonempty(c: &C, b: &V) -> R<bool> {
    if !b.is_block() {
        return Ok(false);
    }
    Ok(c.entries(b)?.iter().any(|e| e.key.is_some()))
}

/// `e.op and e.key and e.key.text == k and type(e.value) == "table" and not e.value.text`
fn keyed_block(e: &En, k: &str) -> bool {
    e.key_is(k) && e.is_block()
}

struct Cr {
    lw: Rc<Lw>,
    /// the module table
    m: Table,
    /// `stellar.script.source` (required at load, as the Lua's local)
    source: Table,
    /// def_block's cache: "folder|name" -> { block, file } or none
    expanded: RefCell<HashMap<String, Option<Table>>>,
    /// special_project_def's table, made on first use
    projects: RefCell<Option<Table>>,
}

impl Cr {
    fn stat(&self, c: &C, kind: &str) -> R<Table> {
        let stats: Table = self.m.get("stats")?;
        match stats.get::<Value>(kind)? {
            Value::Table(s) => Ok(s),
            _ => {
                let s = c.lua.create_table()?;
                s.set("applied", 0.0)?;
                s.set("skipped", c.lua.create_table()?)?;
                stats.set(kind, s.clone())?;
                Ok(s)
            }
        }
    }

    fn applied(&self, c: &C, kind: &str) -> R<Value> {
        let s = self.stat(c, kind)?;
        let n: f64 = s.get("applied")?;
        s.set("applied", n + 1.0)?;
        Ok(Value::Boolean(true))
    }

    /// an effect that did nothing, and why
    fn skipped(&self, c: &C, kind: &str, why: &str) -> R<Value> {
        let s = self.stat(c, kind)?;
        let sk: Table = s.get("skipped")?;
        let n: Option<f64> = sk.get(why)?;
        sk.set(why, n.unwrap_or(0.0) + 1.0)?;
        Ok(Value::Nil)
    }

    fn draw(&self, c: &C) -> R<f64> {
        let rust: Table = c.lua.globals().get("RUST")?;
        rust.get::<Function>("rand")?.call(())
    }

    fn changed(&self) -> R<()> {
        self.m.set("modifiers_changed", true)
    }

    // --- definitions -----------------------------------------------------------------------------

    /// a definition's block with its inline scripts expanded: `{ block, file }`
    fn def_block(&self, c: &C, folder: &str, name: &V) -> R<Option<Table>> {
        let ntext = match name {
            V::Str(s) => s.to_string(),
            V::Num(n) => crate::world::lua_tostring(*n),
            other => return err(format!("attempt to concatenate local 'name' (a {} value)", super::lw::vtype(other))),
        };
        let key = format!("{folder}|{ntext}");
        if let Some(b) = self.expanded.borrow().get(&key) {
            return Ok(b.clone());
        }
        let b = match defget(c, folder, name)? {
            None => None,
            Some(d) => {
                let db = c.require("simscript.db")?;
                let fs: Value = db.get("fs")?;
                let block: Value = d.get("block")?;
                let file: Value = d.get("file")?;
                let label = format!("file: {}", tostring(c, file.clone())?);
                let expand: Function = self.source.get("expand")?;
                let x = expand.call::<Value>((fs, block.clone(), Value::Nil, 0, label));
                let out = c.lua.create_table()?;
                out.set(
                    "block",
                    match x {
                        Ok(v) if truthy(&v) => v,
                        _ => block,
                    },
                )?;
                out.set("file", file)?;
                Some(out)
            }
        };
        self.expanded.borrow_mut().insert(key, b.clone());
        Ok(b)
    }

    // --- deposits --------------------------------------------------------------------------------

    /// the deposit holder of a scope: (type, id, object); 0 a planet, 1 an astral rift, 2 a ship
    fn holder_of(&self, c: &C, kind: &V, id: &V) -> R<(Option<f64>, V, V)> {
        let idn = super::objects::idn(id);
        Ok(match kind.text() {
            Some("planet") => (Some(0.0), id.clone(), c.obj_of("planet", idn)?),
            Some("colony") => {
                let pid = match idn {
                    Some(n) => c.index("colony_planet", n)?,
                    None => V::Nil,
                };
                if pid.truthy() {
                    let o = c.obj_of("planet", super::objects::idn(&pid))?;
                    (Some(0.0), pid, o)
                } else {
                    (None, pid, V::Nil)
                }
            }
            Some("ship") => (Some(2.0), id.clone(), c.obj_of("ship", idn)?),
            Some("astral_rift") => (Some(1.0), id.clone(), c.obj_of("astral_rifts", idn)?),
            _ => (None, V::Nil, V::Nil),
        })
    }

    fn deposit_def(&self, c: &C, key: &V) -> R<Option<Table>> {
        if !key.truthy() {
            return Ok(None);
        }
        self.def_block(c, "common/deposits", key)
    }

    /// CDepositCategory::_bBlocker (`blocker = yes`)
    fn is_blocker(&self, c: &C, d: &Table) -> R<bool> {
        let cat = c.dfield(&block_of(c, d)?, "category")?.unq();
        if !cat.truthy() {
            return Ok(false);
        }
        Ok(match defget(c, "common/deposit_categories", &cat)? {
            Some(cd) => c.dfield(&block_of(c, &cd)?, "blocker")?.eq_str("yes"),
            None => false,
        })
    }

    /// the holder's deposit list
    fn deposit_list(&self, c: &C, obj: &V, create: bool) -> R<V> {
        let mut l = c.field(obj, "deposits")?;
        if !l.is_block() && create {
            l = c.child(obj, "deposits")?;
        }
        Ok(if l.is_block() { l } else { V::Nil })
    }

    /// carrier_binary_flags |= 2 when the deposit type has a country or habitat modifier
    fn flag_carrier(&self, c: &C, obj: &V, d: &Table) -> R<()> {
        let b = block_of(c, d)?;
        if !(nonempty(c, &c.dfield(&b, "country_modifier")?)? || nonempty(c, &c.dfield(&b, "habitat_modifier")?)?) {
            return Ok(());
        }
        let f = c.field(obj, "carrier_binary_flags")?.num().unwrap_or(0.0);
        if lua_mod(f, 4.0) < 2.0 {
            c.set(obj, "carrier_binary_flags", &V::Num(f + 2.0))?;
        }
        Ok(())
    }

    /// a blocker's swap_type: (the type or nil, whether it could be chosen)
    fn blocker_swap(&self, c: &C, d: &Table) -> R<(V, bool)> {
        let b = block_of(c, d)?;
        if c.dfield(&b, "all_blocker_swap_types")?.eq_str("yes") {
            return Ok((V::Nil, false));
        }
        let list = c.dfield(&b, "blocker_swap_types")?;
        let mut names: Vec<Rc<str>> = Vec::new();
        if list.is_block() {
            for e in c.entries(&list)? {
                if e.key.is_none() {
                    if let Some(t) = &e.text {
                        names.push(Rc::from(super::lw::unq(t)));
                    }
                }
            }
        }
        if names.is_empty() {
            return Ok((V::Nil, true));
        }
        if c.dfield(&b, "use_weights_for_blocker_swap_types")?.eq_str("yes") {
            return Ok((V::Nil, false));
        }
        let r = self.draw(c)?;
        Ok((V::Str(names[lua_mod(r, names.len() as f64) as usize].clone()), true))
    }

    /// the first deposit of the holder's list whose type is key
    fn find_deposit(&self, c: &C, obj: &V, key: &V) -> R<Option<f64>> {
        let l = self.deposit_list(c, obj, false)?;
        for v in c.list(&l)? {
            let did = crate::world::lua_tonumber(v.as_bytes());
            let dep = c.obj_of("deposit", did)?;
            if dep.truthy() && c.field(&dep, "type")?.unq().lua_eq(key) {
                return Ok(did);
            }
        }
        Ok(None)
    }

    /// the deposit taken off its holder and out of the store
    fn delete_deposit(&self, c: &C, did: &V, no_flag: bool) -> R<bool> {
        let dep = c.obj_of("deposit", super::objects::idn(did))?;
        if !dep.truthy() {
            return Ok(false);
        }
        let h = c.field(&dep, "deposit_holder")?;
        let htype = if h.truthy() { c.field(&h, "type")?.num() } else { None };
        let hid = if h.truthy() { c.field(&h, "id")?.num() } else { None };
        let obj = match htype {
            Some(0.0) => c.obj_of("planet", hid)?,
            Some(2.0) => c.obj_of("ship", hid)?,
            Some(1.0) => c.obj_of("astral_rifts", hid)?,
            _ => V::Nil,
        };
        let d = self.deposit_def(c, &c.field(&dep, "type")?.unq())?;
        if obj.truthy() {
            let l = self.deposit_list(c, &obj, false)?;
            if l.truthy() {
                c.remove_value(&l, did)?;
            }
            if htype == Some(0.0) && !no_flag {
                if let Some(d) = &d {
                    self.flag_carrier(c, &obj, d)?;
                }
            }
        }
        c.wcall("remove", ("deposit", c.lv(did)?))?;
        Ok(true)
    }

    // --- resources -------------------------------------------------------------------------------

    /// the country's last month's summed income of a resource
    fn last_month_income(&self, c: &C, country: &V, res: &V) -> R<f64> {
        let mut sum = 0.0;
        if let Some(economy) = c.loaded("engine.economy")? {
            let lmt = economy.get::<Value>("last_month")?;
            let lm = match &lmt {
                Value::Table(t) if truthy(&lmt) => t.get::<Value>(c.lv(country)?)?,
                _ => Value::Nil,
            };
            if truthy(&lm) {
                let Value::Table(lm) = lm else {
                    return err("attempt to index local 'lm'");
                };
                if let Value::Table(inc) = lm.get::<Value>("income")? {
                    let rk = c.lv(res)?;
                    for p in inc.pairs::<Value, Value>() {
                        let (_, t) = p?;
                        let Value::Table(t) = t else {
                            return err("attempt to index local 't'");
                        };
                        let x = c.v(t.get::<Value>(rk.clone())?);
                        if x.truthy() {
                            sum += num(&x, "?")?;
                        }
                    }
                }
                return Ok(sum);
            }
        }
        let cobj = c.obj_of("country", super::objects::idn(country))?;
        let inc = c.path(&cobj, &["budget", "last_month", "income"])?;
        let res = res.text().unwrap_or("");
        for e in c.entries(&inc)? {
            if e.key.is_some() && e.text.is_none() {
                for x in c.entries(&e.value)? {
                    if x.key_is(res) {
                        sum += x.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(0.0);
                    }
                }
            }
        }
        Ok(sum)
    }

    fn stockpile(&self, c: &C, country: &V) -> R<V> {
        let co = c.obj_of("country", super::objects::idn(country))?;
        let module = c.path(&co, &["modules", "standard_economy_module"])?;
        if module.is_block() {
            c.child(&module, "resources")
        } else {
            Ok(V::Nil)
        }
    }

    /// the stored research points (tech_status.stored_techpoints = { physics society engineering })
    fn stored_points(&self, c: &C, country: &V) -> R<V> {
        let co = c.obj_of("country", super::objects::idn(country))?;
        let status = c.field(&co, "tech_status")?;
        if !status.is_block() {
            return Ok(V::Nil);
        }
        let mut block = c.field(&status, "stored_techpoints")?;
        if !block.is_block() {
            block = c.child(&status, "stored_techpoints")?;
        }
        while c.len(&block)? < 3 {
            c.wcall("push", (c.lv(&block)?, "0"))?;
        }
        Ok(block)
    }

    fn add_monthly_resource_mult(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "add_monthly_resource_mult";
        let id = tv(c, t, "id")?;
        if !tv(c, t, "kind")?.eq_str("country") || !c.obj_of("country", super::objects::idn(&id))?.truthy() {
            return self.skipped(c, K, "not a country");
        }
        let res = tv(c, t, "resource")?;
        let income = (self.last_month_income(c, &id, &res)? * FP + 0.5).floor();
        let value = tv(c, t, "value")?;
        let mut gained = fmul(income, if value.truthy() { num(&value, "value")? } else { 0.0 });
        let min = tv(c, t, "min")?;
        if min.truthy() {
            let m = num(&min, "min")?;
            if gained < m {
                gained = m;
            }
        }
        let max = tv(c, t, "max")?;
        if max.truthy() {
            let m = num(&max, "max")?;
            if gained > m {
                gained = m;
            }
        }
        let area = match res.text() {
            Some("physics_research") => Some(1usize),
            Some("society_research") => Some(2),
            Some("engineering_research") => Some(3),
            _ => None,
        };
        let block;
        let stock;
        if let Some(area) = area {
            block = self.stored_points(c, &id)?;
            if !block.truthy() {
                return self.skipped(c, K, "no tech_status");
            }
            let e = c.entry(&block, area)?;
            let text = match &e {
                Some(e) if e.key.is_none() => e.text.clone(),
                Some(_) => None,
                None => return err("attempt to index a nil value"),
            };
            stock = fp(&text.map_or(V::Nil, V::Str));
        } else {
            block = self.stockpile(c, &id)?;
            if !block.truthy() {
                return self.skipped(c, K, "no stockpile");
            }
            let rk = res.text().unwrap_or("");
            stock = fp(&c.field(&block, rk)?);
        }
        let mut x = if gained + stock > 0.0 { gained } else { -stock };
        let mult = tv(c, t, "mult")?;
        x = fmul(x, if mult.truthy() { num(&mult, "mult")? } else { FP });
        x = trunc((x + if x < 0.0 { -50000.0 } else { 50000.0 }) / FP) * FP;
        if let Some(area) = area {
            let mut now = stock + x;
            if now < 0.0 {
                now = 0.0;
            }
            let text = c.number_text(now / FP)?;
            c.set_text(&block, area, &text)?;
        } else {
            let mut now = stock + x;
            if now < 0.0 {
                now = 0.0;
            }
            let mut v = now / FP;
            let economy = c.require("engine.economy")?;
            let cap: Value = economy.get::<Function>("capacity")?.call((c.lv(&id)?, c.lv(&res)?))?;
            let cap = c.v(cap);
            if cap.truthy() {
                let cap = num(&cap, "cap")?;
                if v > cap {
                    let s = stock / FP;
                    v = if cap > s { cap } else { s };
                }
            }
            c.wcall("set", (c.lv(&block)?, c.lv(&res)?, v))?;
        }
        let lm = c.lua.create_table()?;
        lm.set("country", c.lv(&id)?)?;
        lm.set("resource", c.lv(&res)?)?;
        lm.set("amount", x / FP)?;
        self.m.set("last_mult", lm)?;
        self.applied(c, K)
    }

    // --- timed modifiers -------------------------------------------------------------------------

    fn items_of(&self, c: &C, obj: &V, create: bool) -> R<V> {
        let mut tm = c.field(obj, "timed_modifier")?;
        if !tm.is_block() {
            if !create {
                return Ok(V::Nil);
            }
            tm = c.child(obj, "timed_modifier")?;
        }
        let mut items = c.field(&tm, "items")?;
        if !items.is_block() {
            if !create {
                return Ok(V::Nil);
            }
            items = c.child(&tm, "items")?;
        }
        Ok(items)
    }

    /// an item's modifier (a bare block's `modifier`), or nil
    fn item_modifier(&self, c: &C, e: &En) -> R<V> {
        if !e.bare_block() {
            return Ok(V::Nil);
        }
        Ok(c.field(&e.value, "modifier")?.unq())
    }

    /// CCountry::AddTimedModifier, CColonyCarrier::AddTimedModifier
    fn add_timed(&self, c: &C, obj: &V, name: &V, days: &V, mult: f64, clear: bool) -> R<()> {
        let items = self.items_of(c, obj, true)?;
        for e in c.entries(&items)? {
            if self.item_modifier(c, &e)?.lua_eq(name) {
                let item = &e.value;
                let old = c.field(item, "days")?.num().unwrap_or(-1.0);
                if old < num(days, "days")? {
                    c.set(item, "days", days)?;
                }
                let om = c.field(item, "multiplier")?;
                let om = if om.truthy() { fp(&om) } else { FP };
                if om != mult {
                    if mult == FP {
                        if let Some(x) = c.entries(item)?.into_iter().find(|x| x.key_is("multiplier")) {
                            c.remove_entry(item, x.pos)?;
                        }
                    } else {
                        c.set(item, "multiplier", &V::Num(mult / FP))?;
                    }
                }
                return Ok(());
            }
        }
        let item = c.new_block()?;
        c.append_q(&item, "modifier", name, true)?;
        c.append(&item, "days", days)?;
        if mult != FP {
            c.append(&item, "multiplier", &V::Num(mult / FP))?;
        }
        if clear {
            c.append(&item, "clear_on_owner_change", &V::s("yes"))?;
        }
        c.push(&items, &item)?;
        Ok(())
    }

    /// the objects an add_modifier in a scope goes to
    fn modifier_holders(&self, c: &C, kind: &V, id: &V) -> R<Vec<V>> {
        let idn = super::objects::idn(id);
        let one = |v: V| if v.truthy() { vec![v] } else { Vec::new() };
        match kind.text() {
            Some("colony") => {
                let pid = match idn {
                    Some(n) => c.index("colony_planet", n)?,
                    None => V::Nil,
                };
                if !pid.truthy() {
                    return Ok(Vec::new());
                }
                Ok(one(c.obj_of("planet", super::objects::idn(&pid))?))
            }
            Some("fleet") => {
                let f = c.obj_of("fleet", idn)?;
                if !f.truthy() {
                    return Ok(Vec::new());
                }
                let class = c.field(&f, "ship_class")?.unq();
                let props = c.field(&f, "properties")?;
                let station = props.is_block() && c.field(&props, "station")?.eq_str("yes");
                if class.eq_str("shipclass_starbase") || station {
                    return Ok(vec![f]);
                }
                let mut out = Vec::new();
                for v in c.list(&c.field(&f, "ships")?)? {
                    let s = c.obj_of("ship", crate::world::lua_tonumber(v.as_bytes()))?;
                    if s.truthy() {
                        out.push(s);
                    }
                }
                Ok(out)
            }
            _ => {
                let kind = match kind {
                    V::Str(s) => s.clone(),
                    _ => return Ok(Vec::new()),
                };
                Ok(one(c.obj_of(&kind, idn)?))
            }
        }
    }

    fn after_root_effect(&self, c: &C) -> R<()> {
        if !truthy(&self.m.get::<Value>("modifiers_changed")?) {
            return Ok(());
        }
        self.m.set("modifiers_changed", false)?;
        let defer: Value = self.m.get("defer")?;
        if truthy(&defer) {
            match defer {
                Value::Function(f) => f.call::<()>(())?,
                other => return err(format!("attempt to call field 'defer' (a {} value)", other.type_name())),
            }
            return Ok(());
        }
        let Some(engine) = c.loaded("engine")? else {
            return Ok(());
        };
        let source: Value = engine.get("modifier_source")?;
        let Value::Table(source) = source else {
            return Ok(());
        };
        let rebuild: Value = source.get("rebuild")?;
        if truthy(&rebuild) {
            match rebuild {
                Value::Function(f) => f.call::<()>(())?,
                other => return err(format!("attempt to call field 'rebuild' (a {} value)", other.type_name())),
            }
            let n: Option<f64> = self.m.get("modifier_updates")?;
            self.m.set("modifier_updates", n.unwrap_or(0.0) + 1.0)?;
        }
        Ok(())
    }

    // --- opinion modifiers -----------------------------------------------------------------------

    fn relation_of(&self, c: &C, us: &V, them: &V, create: bool) -> R<V> {
        let co = c.obj_of("country", super::objects::idn(us))?;
        let mut rm = if co.truthy() { c.field(&co, "relations_manager")? } else { V::Nil };
        if !rm.is_block() {
            if !create || !co.truthy() {
                return Ok(V::Nil);
            }
            rm = c.child(&co, "relations_manager")?;
        }
        for e in c.entries(&rm)? {
            if keyed_block(&e, "relation") && same_num(c.field(&e.value, "country")?.num(), them) {
                return Ok(e.value);
            }
        }
        if !create {
            return Ok(V::Nil);
        }
        let rel = c.new_block()?;
        c.append(&rel, "owner", us)?;
        c.append(&rel, "country", them)?;
        for k in ["shared_rivals", "border_range", "threat", "trust", "relation_current", "relation_last_month"] {
            c.append(&rel, k, &V::Num(0.0))?;
        }
        c.append(&rm, "relation", &rel)?;
        Ok(rel)
    }

    /// COpinionModifier::GetValue in this = us, from = them
    fn opinion_value(&self, c: &C, def: &Table, us: &V, them: &V) -> R<f64> {
        let o = c.dfield(&block_of(c, def)?, "opinion")?;
        if o.is_nil() {
            return Ok(0.0);
        }
        if !o.is_block() {
            return Ok(fp(&o));
        }
        let eval = c.require("simscript.eval")?;
        let s: Function = eval.get("S")?;
        let a: Value = s.call(("country", c.lv(us)?))?;
        let b: Value = s.call(("country", c.lv(them)?))?;
        let file: Value = def.get("file")?;
        let ctx: Value = eval.get::<Function>("new_ctx")?.call((a, b, Value::Nil, file))?;
        let weight: Function = eval.get("weight")?;
        Ok(match weight.call::<Value>((c.lv(&o)?, ctx, 0)) {
            Ok(v) => fp(&c.v(v)),
            Err(_) => 0.0,
        })
    }

    /// the relation's `modifier` entries (of the key, or all): (position, block)
    fn modifier_entries(&self, c: &C, rel: &V, key: Option<&V>) -> R<Vec<(usize, V)>> {
        let mut out = Vec::new();
        for e in c.entries(rel)? {
            if keyed_block(&e, "modifier") {
                let ok = match key {
                    None => true,
                    Some(k) => c.field(&e.value, "modifier")?.unq().lua_eq(k),
                };
                if ok {
                    out.push((e.pos, e.value));
                }
            }
        }
        Ok(out)
    }

    /// CRelation::RemoveOpinion: every entry of the modifier taken out, each replaced by the last
    fn remove_opinion(&self, c: &C, rel: &V, key: &V) -> R<usize> {
        let mut n = 0;
        loop {
            let all = self.modifier_entries(c, rel, None)?;
            let mut hit = None;
            for (k, m) in all.iter().enumerate() {
                if c.field(&m.1, "modifier")?.unq().lua_eq(key) {
                    hit = Some(k);
                    break;
                }
            }
            let Some(hit) = hit else { break };
            let last = all.last().expect("a hit");
            if last.0 != all[hit].0 {
                c.set_entry(rel, all[hit].0, &last.1)?;
            }
            c.remove_entry(rel, last.0)?;
            n += 1;
        }
        Ok(n)
    }

    fn add_opinion_modifier(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "add_opinion_modifier";
        let id = tv(c, t, "id")?;
        let who = tv(c, t, "who")?;
        if !tv(c, t, "kind")?.eq_str("country") || id.lua_eq(&who) {
            return self.skipped(c, K, "not a country / itself");
        }
        if !c.obj_of("country", super::objects::idn(&id))?.truthy() || !c.obj_of("country", super::objects::idn(&who))?.truthy() {
            return self.skipped(c, K, "no country");
        }
        let modifier = tv(c, t, "modifier")?;
        let Some(def) = defget(c, "common/opinion_modifiers", &modifier)? else {
            return self.skipped(c, K, "unknown modifier");
        };
        let b = block_of(c, &def)?;
        let maxv = c.dfield(&b, "max")?;
        let minv = c.dfield(&b, "min")?;
        let maxv = if maxv.truthy() { fp(&maxv) } else { f64::INFINITY };
        let minv = if minv.truthy() { fp(&minv) } else { f64::NEG_INFINITY };
        let mut value = self.opinion_value(c, &def, &id, &who)?;
        let rel = self.relation_of(c, &id, &who, true)?;
        if c.dfield(&b, "accumulative")?.eq_str("yes") {
            if let Some((_, mv)) = self.modifier_entries(c, &rel, Some(&modifier))?.into_iter().next() {
                let mut v = fp(&c.field(&mv, "value")?);
                v += value;
                if v > maxv {
                    v = maxv;
                }
                if v < minv {
                    v = minv;
                }
                c.set(&mv, "value", &V::Num(v / FP))?;
                return self.applied(c, K);
            }
        }
        if c.dfield(&b, "unique")?.eq_str("yes") {
            self.remove_opinion(c, &rel, &modifier)?;
        }
        if value > maxv {
            value = maxv;
        }
        if value < minv {
            value = minv;
        }
        let e = c.new_block()?;
        c.append_q(&e, "modifier", &modifier, true)?;
        let months = c.dfield(&b, "months")?.num();
        let eval = c.require("simscript.eval")?;
        let today = c.v(eval.get::<Function>("today")?.call::<Value>(())?);
        if let Some(months) = months {
            if months > 0.0 {
                c.append_q(&e, "date", &V::s(&date_text(num(&today, "today")? + months * 30.0)), true)?;
            }
        }
        let growth = c.dfield(&b, "growth")?;
        let decays = !c.dfield(&b, "decay")?.is_nil() || !growth.is_nil();
        if decays {
            c.append_q(&e, "start_date", &V::s(&date_text(num(&today, "today")?)), true)?;
        }
        c.append(&e, "value", &V::Num(value / FP))?;
        if decays {
            c.append(&e, "decay", &V::s(if growth.is_nil() { "yes" } else { "no" }))?;
        }
        // after the last modifier entry (the list's end), else after trust
        let mut pos: Option<usize> = None;
        for x in c.entries(&rel)? {
            if x.key_is("modifier") || (pos.is_none() && x.key_is("trust")) {
                pos = Some(x.pos);
            }
        }
        let at = match pos {
            Some(p) => p,
            None => c.len(&rel)?,
        } + 1;
        c.insert(&rel, at, "modifier", &e)?;
        self.applied(c, K)
    }

    fn remove_opinion_modifier(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "remove_opinion_modifier";
        if !tv(c, t, "kind")?.eq_str("country") {
            return self.skipped(c, K, "not a country");
        }
        let id = tv(c, t, "id")?;
        let who = tv(c, t, "who")?;
        let modifier = tv(c, t, "modifier")?;
        let mut n = 0;
        if who.eq_str("all") {
            let co = c.obj_of("country", super::objects::idn(&id))?;
            let rm = if co.truthy() { c.field(&co, "relations_manager")? } else { V::Nil };
            if rm.is_block() {
                for e in c.entries(&rm)? {
                    if keyed_block(&e, "relation") {
                        n += self.remove_opinion(c, &e.value, &modifier)?;
                    }
                }
            }
        } else {
            let rel = self.relation_of(c, &id, &who, false)?;
            if rel.truthy() {
                n = self.remove_opinion(c, &rel, &modifier)?;
            }
        }
        if n == 0 {
            return self.skipped(c, K, "not there");
        }
        self.applied(c, K)
    }

    // --- planets ---------------------------------------------------------------------------------

    fn change_pc(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "change_pc";
        let kind = tv(c, t, "kind")?;
        let id = tv(c, t, "id")?;
        let pid = if kind.eq_str("planet") && id.truthy() {
            id
        } else if kind.eq_str("colony") {
            match super::objects::idn(&id) {
                Some(n) => c.index("colony_planet", n)?,
                None => V::Nil,
            }
        } else {
            V::Nil
        };
        let p = if pid.truthy() { c.obj_of("planet", super::objects::idn(&pid))? } else { V::Nil };
        if !p.truthy() {
            return self.skipped(c, K, "not a planet");
        }
        let class = tv(c, t, "class")?;
        if defget(c, "common/planet_classes", &class)?.is_none() {
            return self.skipped(c, K, "unknown class");
        }
        if c.field(&p, "planet_class")?.unq().lua_eq(&class) {
            return self.skipped(c, K, "the same class");
        }
        c.set_q(&p, "planet_class", &class, true)?;
        let colony = match super::objects::idn(&pid) {
            Some(n) => c.index("planet_colony", n)?,
            None => V::Nil,
        };
        if colony.truthy() {
            let s = self.stat(c, K)?;
            let n: Option<f64> = s.get("colonies")?;
            s.set("colonies", n.unwrap_or(0.0) + 1.0)?;
        }
        self.changed()?;
        let seed = self.draw(c)?;
        if let Some(host) = c.loaded("simscript.host")? {
            host.get::<Function>("on_action")?.call::<()>(("on_planet_class_changed", "planet", c.lv(&pid)?, seed))?;
        }
        self.applied(c, K)
    }

    // --- surveys ---------------------------------------------------------------------------------

    fn remove_surveyed(&self, c: &C, country: &V, ty: f64, id: &V) -> R<bool> {
        let co = c.obj_of("country", super::objects::idn(country))?;
        let b = if co.truthy() { c.field(&co, "surveyed_deposit_holders")? } else { V::Nil };
        if !b.is_block() {
            return Ok(false);
        }
        for e in c.entries(&b)? {
            if e.bare_block() && c.field(&e.value, "type")?.num() == Some(ty) && same_num(c.field(&e.value, "id")?.num(), id) {
                c.remove_at(&b, e.pos)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn set_surveyed(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "set_surveyed";
        let survey = c.require("engine.fleets.survey")?;
        let host = match c.loaded("simscript.host")? {
            Some(h) => Value::Table(h),
            None => Value::Nil,
        };
        let surveyor = tv(c, t, "surveyor")?;
        if !c.obj_of("country", super::objects::idn(&surveyor))?.truthy() {
            return self.skipped(c, K, "no surveyor");
        }
        let kind = tv(c, t, "kind")?;
        let id = tv(c, t, "id")?;
        let surveyed = truthy(&t.get::<Value>("surveyed")?);
        let add: Function = survey.get("add_surveyed")?;
        if kind.eq_str("system") {
            let g = c.obj_of("galactic_object", super::objects::idn(&id))?;
            if !g.truthy() {
                return self.skipped(c, K, "no system");
            }
            let mut holders = Vec::new();
            for v in c.fields(&g, "planet")? {
                if let V::Str(s) = &v {
                    if let Some(n) = crate::world::lua_tonumber(s.as_bytes()) {
                        holders.push(n);
                    }
                }
            }
            for h in holders {
                if surveyed {
                    add.call::<()>((c.lv(&surveyor)?, 0.0, h, Value::Nil, host.clone()))?;
                } else {
                    self.remove_surveyed(c, &surveyor, 0.0, &V::Num(h))?;
                }
            }
            return self.applied(c, K);
        }
        let (htype, hid, _) = self.holder_of(c, &kind, &id)?;
        let Some(htype) = htype else {
            return self.skipped(c, K, "not a deposit holder");
        };
        if surveyed {
            add.call::<()>((c.lv(&surveyor)?, htype, c.lv(&hid)?, Value::Nil, host))?;
        } else {
            self.remove_surveyed(c, &surveyor, htype, &hid)?;
        }
        self.applied(c, K)
    }

    // --- countries -------------------------------------------------------------------------------

    fn add_timeline_event(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "add_timeline_event";
        let co = if tv(c, t, "kind")?.eq_str("country") { c.obj_of("country", super::objects::idn(&tv(c, t, "id")?))? } else { V::Nil };
        if !co.truthy() {
            return self.skipped(c, K, "not a country");
        }
        let list = c.child(&co, "timeline_events")?;
        let item = c.new_block()?;
        c.append_q(&item, "date", &V::s(&date_text(num(&tv(c, t, "date")?, "date")?)), true)?;
        if let Value::Table(targets) = t.get::<Value>("targets")? {
            if targets.raw_len() > 0 {
                let data = c.lua.create_table()?;
                let types = c.lua.create_table()?;
                let mut i = 0;
                for x in targets.sequence_values::<Value>() {
                    let Value::Table(x) = x? else {
                        return err("attempt to index local 'x'");
                    };
                    i += 1;
                    let d = c.lua.create_table()?;
                    d.set("text", tostring(c, x.get::<Value>("id")?)?)?;
                    data.raw_set(i, d)?;
                    let kind: Value = x.get("kind")?;
                    let ty = c.lua.create_table()?;
                    match &kind {
                        Value::String(s) if s.as_bytes() == b"system" => ty.set("text", "galactic_object")?,
                        _ => ty.set("text", kind)?,
                    }
                    types.raw_set(i, ty)?;
                }
                c.append(&item, "data", &V::T(data))?;
                c.append(&item, "types", &V::T(types))?;
            }
        }
        c.append_q(&item, "definition", &tv(c, t, "definition")?, true)?;
        c.push(&list, &item)?;
        self.applied(c, K)
    }

    // --- event chains and special projects -------------------------------------------------------

    fn events_block(&self, c: &C, country: &V, create: bool) -> R<V> {
        let co = c.obj_of("country", super::objects::idn(country))?;
        if !co.truthy() {
            return Ok(V::Nil);
        }
        let b = c.field(&co, "events")?;
        if !b.is_block() {
            if !create {
                return Ok(V::Nil);
            }
            return c.child(&co, "events");
        }
        Ok(b)
    }

    fn chain_entry(&self, c: &C, evb: &V, key: &V) -> R<Option<En>> {
        for e in c.entries(evb)? {
            if keyed_block(&e, "event_chain") && c.field(&e.value, "event_chain")?.unq().lua_eq(key) {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }

    fn begin_event_chain(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "begin_event_chain";
        let chain = tv(c, t, "chain")?;
        if defget(c, "common/event_chains", &chain)?.is_none() {
            return self.skipped(c, K, "unknown chain");
        }
        let evb = self.events_block(c, &tv(c, t, "country")?, true)?;
        if !evb.truthy() {
            return self.skipped(c, K, "no country");
        }
        if self.chain_entry(c, &evb, &chain)?.is_some() {
            return self.skipped(c, K, "active already");
        }
        let b = c.new_block()?;
        c.append_q(&b, "event_chain", &chain, true)?;
        c.wcall("append", (c.lv(&b)?, "scope", t.get::<Value>("scope")?))?;
        let mut pos = 0;
        for e in c.entries(&evb)? {
            if e.key_is("event_chain") {
                pos = e.pos;
            }
        }
        c.insert(&evb, pos + 1, "event_chain", &b)?;
        self.applied(c, K)
    }

    fn end_event_chain(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "end_event_chain";
        let country = tv(c, t, "country")?;
        let chain = tv(c, t, "chain")?;
        let evb = self.events_block(c, &country, false)?;
        let e = if evb.truthy() { self.chain_entry(c, &evb, &chain)? } else { None };
        let Some(e) = e else {
            return self.skipped(c, K, "not active");
        };
        c.remove_entry(&evb, e.pos)?;
        let mut removed = Vec::new();
        let n = c.len(&evb)?;
        for i in (1..=n).rev() {
            let Some(x) = c.entry(&evb, i)? else { continue };
            if keyed_block(&x, "special_project") {
                let key = c.field(&x.value, "special_project")?.unq();
                let d = if key.truthy() { self.special_project_def(c, &c.lv(&key)?)? } else { Value::Nil };
                if let Value::Table(d) = d {
                    if c.dfield(&block_of(c, &d)?, "event_chain")?.unq().lua_eq(&chain) {
                        if let Some(id) = c.field(&x.value, "id")?.num() {
                            removed.push(V::Num(id));
                        }
                        c.remove_entry(&evb, i)?;
                    }
                }
            }
        }
        if !removed.is_empty() {
            self.remove_project_research(c, &country, &removed)?;
        }
        self.applied(c, K)
    }

    fn add_event_chain_counter(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "add_event_chain_counter";
        let chain = tv(c, t, "chain")?;
        let evb = self.events_block(c, &tv(c, t, "country")?, false)?;
        let e = if evb.truthy() { self.chain_entry(c, &evb, &chain)? } else { None };
        let Some(e) = e else {
            return self.skipped(c, K, "not active");
        };
        let counter = tv(c, t, "counter")?;
        let ckey = match &counter {
            V::Str(s) => s.to_string(),
            V::Num(n) => crate::world::lua_tostring(*n),
            other => return err(format!("add_event_chain_counter: a counter key expected, got {}", super::lw::vtype(other))),
        };
        let d = defget(c, "common/event_chains", &chain)?;
        let cdef = match &d {
            Some(d) => c.dfield(&block_of(c, d)?, "counter")?,
            None => V::Nil,
        };
        let maxb = if cdef.is_block() { c.dfield(&cdef, &ckey)? } else { V::Nil };
        let max = if maxb.is_block() { c.dfield(&maxb, "max")?.num() } else { None };
        let cb = c.child(&e.value, "counter")?;
        let mut v = c.field(&cb, &ckey)?.num().unwrap_or(0.0) + num(&tv(c, t, "amount")?, "amount")?;
        if v < 0.0 {
            v = 0.0;
        }
        if let Some(max) = max {
            if v > max {
                v = max;
            }
        }
        c.wcall("set", (c.lv(&cb)?, c.lv(&counter)?, v))?;
        self.applied(c, K)
    }

    /// the special project types (common/special_projects: `special_project = { key = "X" ... }`)
    fn special_project_def(&self, c: &C, key: &Value) -> R<Value> {
        if self.projects.borrow().is_none() {
            let projects = c.lua.create_table()?;
            let db = c.require("simscript.db")?;
            let fs: Value = db.get("fs")?;
            let files: Value = self.source.get::<Function>("files")?.call((fs.clone(), "common/special_projects", "txt"))?;
            let parse: Function = self.source.get("parse")?;
            if let Value::Table(files) = files {
                for file in files.sequence_values::<Value>() {
                    let file = file?;
                    let parsed: Value = parse.call((fs.clone(), file.clone()))?;
                    let parsed = if truthy(&parsed) { c.v(parsed) } else { V::Nil };
                    for e in c.entries(&parsed)? {
                        if e.key.is_some() && e.is_block() {
                            let k = c.dfield(&e.value, "key")?.unq();
                            if k.truthy() {
                                let rec = c.lua.create_table()?;
                                rec.set("block", c.lv(&e.value)?)?;
                                rec.set("file", file.clone())?;
                                projects.set(c.lv(&k)?, rec)?;
                            }
                        }
                    }
                }
            }
            *self.projects.borrow_mut() = Some(projects);
        }
        let p = self.projects.borrow().clone().expect("made");
        if let Value::Nil = key {
            return Ok(Value::Nil);
        }
        p.get(key.clone())
    }

    /// research queue items of special projects taken out (the tech_status queues'
    /// `special_project = id`)
    fn remove_project_research(&self, c: &C, country: &V, ids: &[V]) -> R<()> {
        let co = c.obj_of("country", super::objects::idn(country))?;
        let status = c.field(&co, "tech_status")?;
        if !status.is_block() {
            return Ok(());
        }
        self.scrub(c, &status, 0, ids)
    }

    fn scrub(&self, c: &C, b: &V, depth: u32, ids: &[V]) -> R<()> {
        if depth > 4 || !b.is_block() {
            return Ok(());
        }
        let n = c.len(b)?;
        for i in (1..=n).rev() {
            let Some(x) = c.entry(b, i)? else { continue };
            // a keyed entry's value, or a bare block itself (a bare token is skipped)
            if x.key.is_none() && !x.bare_block() {
                continue;
            }
            let v = &x.value;
            if v.is_block() {
                let sp = c.field(v, "special_project")?.num();
                if sp.is_some_and(|n| ids.iter().any(|id| id.lua_eq(&V::Num(n)))) {
                    c.remove_at(b, i)?;
                    continue;
                }
            }
            self.scrub(c, v, depth + 1, ids)?;
        }
        Ok(())
    }

    fn enable_special_project(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "enable_special_project";
        let project = t.get::<Value>("project")?;
        if !truthy(&self.special_project_def(c, &project)?) {
            return self.skipped(c, K, "unknown project");
        }
        let evb = self.events_block(c, &tv(c, t, "country")?, true)?;
        if !evb.truthy() {
            return self.skipped(c, K, "no country");
        }
        let id = c.field(&evb, "next_special_project_id")?.num().unwrap_or(1.0);
        c.set(&evb, "next_special_project_id", &V::Num(id + 1.0))?;
        let b = c.new_block()?;
        c.append(&b, "id", &V::Num(id))?;
        c.wcall("append", (c.lv(&b)?, "special_project", project, true))?;
        c.wcall("append", (c.lv(&b)?, "scope", t.get::<Value>("scope")?))?;
        if let Value::Table(loc) = t.get::<Value>("location")? {
            let kind = tv(c, &loc, "kind")?;
            let lid: Value = loc.get("id")?;
            let htype = match kind.text() {
                Some("planet") => Some(2.0),
                Some("ship") => Some(1.0),
                Some("system") => Some(0.0),
                _ => None,
            };
            if let Some(h) = htype {
                let co = c.new_block()?;
                c.append(&co, "type", &V::Num(h))?;
                c.wcall("append", (c.lv(&co)?, "id", lid.clone()))?;
                c.append(&b, "coordinate", &co)?;
            }
            if kind.eq_str("planet") || kind.eq_str("ship") {
                let carrier = c.new_block()?;
                c.append(&carrier, "type", &kind)?;
                c.wcall("append", (c.lv(&carrier)?, "reference", lid))?;
                c.append(&b, "carrier", &carrier)?;
            }
        }
        let r = self.draw(c)?;
        let define = c.def("common/defines", "NAI")?;
        let rv = match &define {
            Some(d) => c.dfield(&block_of(c, d)?, "AI_COMMUNICATIONS_RANDOM_VALUE")?.num().unwrap_or(1.0),
            None => 1.0,
        };
        let wait = tv(c, t, "wait")?;
        let wait = if wait.truthy() { num(&wait, "wait")? } else { 0.0 };
        let days = trunc(wait) + if rv > 0.0 { lua_mod(r, rv) } else { 0.0 };
        let eval = c.require("simscript.eval")?;
        let today = c.v(eval.get::<Function>("today")?.call::<Value>(())?);
        c.append_q(&b, "ai_research_date", &V::s(&date_text(num(&today, "today")? + days)), true)?;
        let mut pos = 0;
        for e in c.entries(&evb)? {
            if e.key_is("special_project") || e.key_is("event_chain") {
                pos = e.pos;
            }
        }
        c.insert(&evb, pos + 1, "special_project", &b)?;
        self.applied(c, K)?;
        Ok(Value::Number(id))
    }

    fn abort_special_project(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "abort_special_project";
        let country = tv(c, t, "country")?;
        let evb = self.events_block(c, &country, false)?;
        if !evb.truthy() {
            return self.skipped(c, K, "no country");
        }
        let project = tv(c, t, "project")?;
        let mut removed = Vec::new();
        let n = c.len(&evb)?;
        for i in (1..=n).rev() {
            let Some(x) = c.entry(&evb, i)? else { continue };
            if keyed_block(&x, "special_project") && c.field(&x.value, "special_project")?.unq().lua_eq(&project) {
                if let Some(id) = c.field(&x.value, "id")?.num() {
                    removed.push(V::Num(id));
                }
                c.remove_entry(&evb, i)?;
            }
        }
        if removed.is_empty() {
            return self.skipped(c, K, "none");
        }
        self.remove_project_research(c, &country, &removed)?;
        self.applied(c, K)
    }

    fn set_site_progress_locked(&self, c: &C, t: &Table) -> R<Value> {
        const K: &str = "set_site_progress_locked";
        let kind = tv(c, t, "kind")?;
        let id = super::objects::idn(&tv(c, t, "id")?);
        let locked = truthy(&t.get::<Value>("locked")?);
        if kind.eq_str("archaeological_site") {
            let s = c.obj_of("sites", id)?;
            if !s.truthy() {
                return self.skipped(c, K, "no site");
            }
            if locked {
                c.set(&s, "locked", &V::s("yes"))?;
            } else if let Some(e) = c.entries(&s)?.into_iter().find(|e| e.key_is("locked")) {
                c.remove_entry(&s, e.pos)?;
            }
            return self.applied(c, K);
        } else if kind.eq_str("first_contact") {
            let fc = c.obj_of("first_contact", id)?;
            if !fc.truthy() {
                return self.skipped(c, K, "no first contact");
            }
            let st = c.field(&fc, "status")?.unq();
            if !st.eq_str("finished") && !st.eq_str("aborted") {
                c.set(&fc, "status", &V::s(if locked { "locked" } else { "in_progress" }))?;
            }
            return self.applied(c, K);
        }
        self.skipped(c, K, "not a site")
    }

    // --- report ----------------------------------------------------------------------------------

    fn report(&self, c: &C) -> R<String> {
        let stats: Table = self.m.get("stats")?;
        let mut kinds: Vec<String> = Vec::new();
        for p in stats.pairs::<String, Value>() {
            kinds.push(p?.0);
        }
        kinds.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        let mut parts = Vec::new();
        for k in kinds {
            let s: Table = stats.get(k.as_str())?;
            let mut why: Vec<String> = Vec::new();
            let sk: Table = s.get("skipped")?;
            for p in sk.pairs::<String, f64>() {
                let (w, n) = p?;
                why.push(format!("{w} {}", n as i64));
            }
            why.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            let applied: f64 = s.get("applied")?;
            parts.push(format!("{k} {}{}", applied as i64, if why.is_empty() { String::new() } else { format!(" (not: {})", why.join(", ")) }));
        }
        let mut out = format!("script creation: {}", if parts.is_empty() { "nothing applied".to_string() } else { parts.join("; ") });
        let es = c.loaded("engine.script.event_save")?;
        if let Some(es) = &es {
            let r: mlua::String = es.get::<Function>("report")?.call(())?;
            out.push('\n');
            out.push_str(&r.to_string_lossy());
        }
        let eval = c.require("simscript.eval")?;
        let st: Table = eval.get("stats")?;
        let n = |k: &str| -> R<i64> { Ok(st.get::<Option<f64>>(k)?.unwrap_or(0.0) as i64) };
        let delayed = match &es {
            Some(es) => {
                let s: Table = es.get("stats")?;
                s.get::<Option<f64>>("delayed")?.unwrap_or(0.0) as i64
            }
            None => 0,
        };
        out.push_str(&format!(
            "\nevents: {} option draws (AI), {} human options, {} random_events draws, {} delayed loaded or queued, {} delayed fired",
            n("option_draws")?,
            n("human_options")?,
            n("random_event_draws")?,
            delayed + n("delayed_queued")?,
            n("delayed_fired")?
        ));
        let errors: Table = self.m.get("errors")?;
        for e in errors.sequence_values::<Value>() {
            out.push_str("\n  error: ");
            out.push_str(&tostring(c, e?)?);
        }
        Ok(out)
    }
}

/// The Lua module (`engine.script.creation`).
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let require: Function = lua.globals().get("require")?;
    require.call::<Value>("engine.world")?;
    require.call::<Value>("engine.defs")?;
    let systems: Table = require.call("engine.systems")?;
    let source: Table = require.call("stellar.script.source")?;

    let m = lua.create_table()?;
    m.set("stats", lua.create_table()?)?;
    m.set("errors", lua.create_table()?)?;
    let cr = Rc::new(Cr { lw: lw.clone(), m: m.clone(), source, expanded: RefCell::new(HashMap::new()), projects: RefCell::new(None) });

    macro_rules! f {
        ($name:literal, |$o:ident, $c:ident, $a:ident| $body:expr) => {{
            let $o = cr.clone();
            m.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $o.lw.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    fn s_arg(c: &C, a: &MultiValue, i: usize) -> R<String> {
        match c.v(arg(a, i)) {
            V::Str(s) => Ok(s.to_string()),
            V::Num(n) => Ok(crate::world::lua_tostring(n)),
            other => err(format!("bad argument #{} (string expected, got {})", i + 1, super::lw::vtype(&other))),
        }
    }
    f!("applied", |o, c, a| Ok(one(o.applied(&c, &s_arg(&c, &a, 0)?)?)));
    f!("skipped", |o, c, a| Ok(one(o.skipped(&c, &s_arg(&c, &a, 0)?, &s_arg(&c, &a, 1)?)?)));
    f!("draw", |o, c, a| {
        let _ = &a;
        Ok(one(Value::Number(o.draw(&c)?)))
    });
    f!("fp", |o, c, a| {
        let _ = &o;
        Ok(one(Value::Number(fp(&c.v(arg(&a, 0))))))
    });
    f!("fmul", |o, c, a| {
        let _ = &o;
        let x = num(&c.v(arg(&a, 0)), "a")?;
        let y = num(&c.v(arg(&a, 1)), "b")?;
        Ok(one(Value::Number(fmul(x, y))))
    });
    f!("trunc", |o, c, a| {
        let _ = &o;
        Ok(one(Value::Number(trunc(num(&c.v(arg(&a, 0)), "x")?))))
    });
    f!("unq", |o, c, a| {
        let _ = (&o, &c);
        Ok(one(match arg(&a, 0) {
            Value::String(s) => {
                let b = s.as_bytes().to_vec();
                if b.len() >= 2 && b[0] == b'"' && b[b.len() - 1] == b'"' {
                    Value::String(c.lua.create_string(&b[1..b.len() - 1])?)
                } else {
                    Value::String(s)
                }
            }
            other => other,
        }))
    });
    f!("def_block", |o, c, a| {
        let folder = s_arg(&c, &a, 0)?;
        Ok(one(match o.def_block(&c, &folder, &c.v(arg(&a, 1)))? {
            Some(t) => Value::Table(t),
            None => Value::Nil,
        }))
    });
    f!("holder_of", |o, c, a| {
        let (h, id, obj) = o.holder_of(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?;
        Ok(MultiValue::from_vec(vec![h.map_or(Value::Nil, Value::Number), c.lv(&id)?, c.lv(&obj)?]))
    });
    f!("delete_deposit", |o, c, a| Ok(one(Value::Boolean(o.delete_deposit(&c, &c.v(arg(&a, 0)), truthy(&arg(&a, 1)))?))));
    f!("last_month_income", |o, c, a| Ok(one(Value::Number(o.last_month_income(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    f!("relation_of", |o, c, a| {
        let r = o.relation_of(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)), truthy(&arg(&a, 2)))?;
        Ok(one(c.lv(&r)?))
    });
    f!("special_project_def", |o, c, a| Ok(one(o.special_project_def(&c, &arg(&a, 0))?)));
    f!("remove_project_research", |o, c, a| {
        let mut ids = Vec::new();
        if let Value::Table(t) = arg(&a, 1) {
            for x in t.sequence_values::<Value>() {
                ids.push(c.v(x?));
            }
        } else {
            return err("bad argument #1 to 'ipairs' (table expected)");
        }
        o.remove_project_research(&c, &c.v(arg(&a, 0)), &ids)?;
        Ok(MultiValue::new())
    });
    f!("after_root_effect", |o, c, a| {
        let _ = &a;
        o.after_root_effect(&c)?;
        Ok(MultiValue::new())
    });
    f!("report", |o, c, a| {
        let _ = &a;
        Ok(one(Value::String(c.lua.create_string(o.report(&c)?)?)))
    });

    // the appliers
    let effects: Table = systems.get("effects")?;
    macro_rules! reg {
        ($name:literal, |$o:ident, $c:ident, $t:ident| $body:expr) => {{
            let $o = cr.clone();
            effects.set(
                $name,
                lua.create_function(move |lua, $t: Value| {
                    let $c = $o.lw.cx(lua)?;
                    let $t = match $t {
                        Value::Table(t) => t,
                        other => return err(format!("{}: a table expected, got {}", $name, other.type_name())),
                    };
                    $body
                })?,
            )?;
        }};
    }

    // add_deposit: t = { kind, id, deposit (a type key) }
    reg!("add_deposit", |o, c, t| {
        const K: &str = "add_deposit";
        let (htype, hid, obj) = o.holder_of(&c, &tv(&c, &t, "kind")?, &tv(&c, &t, "id")?)?;
        if !obj.truthy() {
            return o.skipped(&c, K, "no deposit holder");
        }
        let dep = tv(&c, &t, "deposit")?;
        let Some(d) = o.deposit_def(&c, &dep)? else {
            return o.skipped(&c, K, "unknown type");
        };
        let mut swap = V::Nil;
        if o.is_blocker(&c, &d)? {
            let (s, ok) = o.blocker_swap(&c, &d)?;
            if !ok {
                return o.skipped(&c, K, "blocker with a weighted swap type (_Randomize not ported)");
            }
            swap = s;
        }
        let create = c.require("engine.fleets.create")?;
        let alloc: MultiValue = create.get::<Function>("allocate")?.call("deposit")?;
        let id = arg(&alloc, 0);
        let e = arg(&alloc, 1);
        let block = c.new_block()?;
        c.wcall("append", (c.lv(&block)?, "type", t.get::<Value>("deposit")?, true))?;
        if swap.truthy() {
            c.append_q(&block, "swap_type", &swap, true)?;
        }
        let h = c.new_block()?;
        c.append(&h, "type", &htype.map_or(V::Nil, V::Num))?;
        c.append(&h, "id", &hid)?;
        c.append(&block, "deposit_holder", &h)?;
        create.get::<Function>("place")?.call::<()>(("deposit", id.clone(), e, c.lv(&block)?))?;
        let l = o.deposit_list(&c, &obj, true)?;
        c.wcall("append_value", (c.lv(&l)?, id.clone()))?;
        if htype == Some(0.0) {
            o.flag_carrier(&c, &obj, &d)?;
        }
        o.applied(&c, K)?;
        Ok(id)
    });
    // remove_deposit: t = { kind, id, deposit (a type key, or nil for `yes`) }
    reg!("remove_deposit", |o, c, t| {
        const K: &str = "remove_deposit";
        let mut kind = tv(&c, &t, "kind")?;
        let mut id = tv(&c, &t, "id")?;
        let mut key = tv(&c, &t, "deposit")?;
        if kind.eq_str("deposit") {
            let dep = c.obj_of("deposit", super::objects::idn(&id))?;
            if !dep.truthy() {
                return o.skipped(&c, K, "no deposit");
            }
            if !key.truthy() {
                key = c.field(&dep, "type")?.unq();
            }
            let h = c.field(&dep, "deposit_holder")?;
            let htype = c.field(&h, "type")?.num();
            let hid = c.field(&h, "id")?.num();
            kind = match htype {
                Some(0.0) => V::s("planet"),
                Some(2.0) => V::s("ship"),
                Some(1.0) => V::s("astral_rift"),
                _ => return o.skipped(&c, K, "no deposit holder"),
            };
            id = hid.map_or(V::Nil, V::Num);
        }
        let (_, _, obj) = o.holder_of(&c, &kind, &id)?;
        if !obj.truthy() {
            return o.skipped(&c, K, "no deposit holder");
        }
        if !key.truthy() {
            return o.skipped(&c, K, "no type (yes outside a deposit scope)");
        }
        let Some(did) = o.find_deposit(&c, &obj, &key)? else {
            return o.skipped(&c, K, "the holder has none of the type");
        };
        o.delete_deposit(&c, &V::Num(did), false)?;
        o.applied(&c, K)
    });
    // clear_deposits = yes: every deposit of the carrier deleted, the list emptied; no carrier flag
    reg!("clear_deposits", |o, c, t| {
        const K: &str = "clear_deposits";
        let (_, _, obj) = o.holder_of(&c, &tv(&c, &t, "kind")?, &tv(&c, &t, "id")?)?;
        if !obj.truthy() {
            return o.skipped(&c, K, "no deposit holder");
        }
        let l = o.deposit_list(&c, &obj, false)?;
        let ids: Vec<f64> = c.list_nums(&l)?.into_iter().flatten().collect();
        for did in ids {
            o.delete_deposit(&c, &V::Num(did), true)?;
        }
        o.applied(&c, K)
    });
    reg!("add_monthly_resource_mult", |o, c, t| o.add_monthly_resource_mult(&c, &t));
    // add_modifier: t = { kind, id, modifier, days, mult (raw), clear }
    reg!("add_timed_modifier", |o, c, t| {
        let holders = o.modifier_holders(&c, &tv(&c, &t, "kind")?, &tv(&c, &t, "id")?)?;
        if holders.is_empty() {
            return o.skipped(&c, "add_modifier", "no object");
        }
        let name = tv(&c, &t, "modifier")?;
        let days = tv(&c, &t, "days")?;
        let mult = tv(&c, &t, "mult")?;
        let mult = if mult.truthy() { num(&mult, "mult")? } else { FP };
        let clear = truthy(&t.get::<Value>("clear")?);
        for obj in &holders {
            o.add_timed(&c, obj, &name, &days, mult, clear)?;
        }
        o.changed()?;
        o.applied(&c, "add_modifier")
    });
    // remove_modifier: t = { kind, id, modifier }: the first item of the modifier taken out
    reg!("remove_timed_modifier", |o, c, t| {
        let holders = o.modifier_holders(&c, &tv(&c, &t, "kind")?, &tv(&c, &t, "id")?)?;
        let name = tv(&c, &t, "modifier")?;
        let mut removed = false;
        for obj in &holders {
            let items = o.items_of(&c, obj, false)?;
            for e in c.entries(&items)? {
                if o.item_modifier(&c, &e)?.lua_eq(&name) {
                    c.remove_at(&items, e.pos)?;
                    removed = true;
                    break;
                }
            }
        }
        if !removed {
            return o.skipped(&c, "remove_modifier", "not there");
        }
        o.changed()?;
        o.applied(&c, "remove_modifier")
    });
    reg!("add_opinion_modifier", |o, c, t| o.add_opinion_modifier(&c, &t));
    reg!("remove_opinion_modifier", |o, c, t| o.remove_opinion_modifier(&c, &t));
    reg!("change_pc", |o, c, t| o.change_pc(&c, &t));
    reg!("set_surveyed", |o, c, t| o.set_surveyed(&c, &t));
    reg!("add_timeline_event", |o, c, t| o.add_timeline_event(&c, &t));
    reg!("begin_event_chain", |o, c, t| o.begin_event_chain(&c, &t));
    reg!("end_event_chain", |o, c, t| o.end_event_chain(&c, &t));
    reg!("add_event_chain_counter", |o, c, t| o.add_event_chain_counter(&c, &t));
    reg!("enable_special_project", |o, c, t| o.enable_special_project(&c, &t));
    reg!("abort_special_project", |o, c, t| o.abort_special_project(&c, &t));
    reg!("set_site_progress_locked", |o, c, t| o.set_site_progress_locked(&c, &t));
    // add_experience: t = { kind = "leader", id, amount } (CLeader::AddExperience)
    reg!("add_experience", |o, c, t| {
        let id = tv(&c, &t, "id")?;
        if !tv(&c, &t, "kind")?.eq_str("leader") || !c.obj_of("leaders", super::objects::idn(&id))?.truthy() {
            return o.skipped(&c, "add_experience", "not a leader");
        }
        let leaders = c.require("engine.leaders")?;
        leaders.get::<Function>("add_experience")?.call::<()>((c.lv(&id)?, t.get::<Value>("amount")?))?;
        o.applied(&c, "add_experience")
    });
    Ok(m)
}

//! `engine.script.objects_fleets` in Rust: fleets, ships and ship designs made by script
//! (create_fleet, create_ship, set_owner on a fleet, set_location, set_fleet_stance), over the
//! constructors of engine/fleets/create.lua, from the 4.5.2 Linux build (docs/script_objects.md
//! "Fleets and ships").
//!
//! Designs: `design = "NAME"` is a global design (common/global_ship_designs), made in the
//! ship_design store when first used (CShipDesignManager::GetOrCreateGlobalShipDesign);
//! `random_existing_design = <ship size>` picks among the country's designs with a growth stage of
//! that size (CCountry::FindRandomShipDesignFromSize: one draw) and, when it has none, makes one
//! (CCountry::CreateAndAddDefaultShipDesign). The game's ship designer behind the latter is not
//! ported: `designs.default` makes a design of the start's shape (the 2200.01.11 save's: the size's
//! section of the highest ai_weight, the best researched component of each required set, armor and
//! shields in the utility slots, the best researched weapon in the weapon slots) [I].
//!
//! engine.fleets.create, engine.script.runtime and engine.fleets.path are called through their Lua
//! fields, at call time.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, unq, Lw, C, R, V};
use super::objects::{eval_of, idn, names, need_num, pick, scope, sub, truthy, tv, Ob};

/// A template of a folder, in the game's database order.
#[derive(Clone)]
struct Tpl {
    key: Rc<str>,
    kind: Rc<str>,
    block: V,
}

/// What a component's `potential` is probed with.
struct P {
    size: String,
    class: V,
    country: Option<f64>,
}

struct Fl {
    ob: Rc<Ob>,
    /// engine.fleets.create
    create: Table,
    /// engine.script.runtime
    rt: Table,
    /// the Lua `designs` table (its `made` field is kept there)
    designs: Table,
    ordered: RefCell<HashMap<String, Rc<Vec<Tpl>>>>,
    global_ids: RefCell<HashMap<String, f64>>,
}

const FAMILIES: [&str; 19] = [
    "CORVETTE",
    "DESTROYER",
    "CRUISER",
    "BATTLESHIP",
    "TITAN",
    "COLOSSUS",
    "JUGGERNAUT",
    "STARBASE",
    "PLATFORM",
    "ION_CANNON",
    "FRIGATE",
    "FE_",
    "BIO",
    "MAULER",
    "WEAVER",
    "HARBINGER",
    "ARKSHIP",
    "GRAVITY_SNARE",
    "NOMAD",
];

/// the size family a required component goes with: STARBASE for starbases, PLATFORM for military
/// stations, else the corvette's [I]
fn family_of(size: &str) -> &'static str {
    if size.starts_with("starbase") {
        "STARBASE"
    } else if size.starts_with("military_station") {
        "PLATFORM"
    } else {
        "CORVETTE"
    }
}

fn key_family(key: &str) -> Option<&'static str> {
    FAMILIES.iter().copied().find(|f| key.contains(f))
}

/// `s:match("^(%a+)_")`
fn slot_size(s: &str) -> Option<&str> {
    let n = s.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
    if n > 0 && s.as_bytes().get(n) == Some(&b'_') {
        Some(&s[..n])
    } else {
        None
    }
}

/// `{ x }`: a list of one block
fn one_block(c: &C, b: &V) -> R<V> {
    let t = c.lua.create_table()?;
    t.raw_set(1, c.lv(b)?)?;
    Ok(V::T(t))
}

/// `world.<name>(...)` with the Lua values as they are
fn wraw(c: &C, name: &str, args: impl mlua::IntoLuaMulti) -> R<MultiValue> {
    c.w.get::<Function>(name)?.call(args)
}

fn first(m: MultiValue) -> Value {
    m.into_iter().next().unwrap_or(Value::Nil)
}

/// the fleet's `x`, `y` and `origin` given to each of a ship's coordinates
fn ship_at(c: &C, s: &V, mc: &V) -> R<()> {
    for k in ["coordinate", "target_coordinate"] {
        let sc = if s.truthy() { c.field(s, k)? } else { V::Nil };
        if sc.is_block() && mc.is_block() {
            for kk in ["x", "y", "origin"] {
                let v = c.field(mc, kk)?;
                if !v.is_nil() {
                    c.set(&sc, kk, &v)?;
                }
            }
        }
    }
    Ok(())
}

impl Fl {
    // --- templates in the game's database order (the files in load order, then in each file) ---

    fn ordered(&self, c: &C, folder: &str) -> R<Rc<Vec<Tpl>>> {
        if let Some(l) = self.ordered.borrow().get(folder) {
            return Ok(l.clone());
        }
        let mut l = Vec::new();
        let require: Function = c.lua.globals().get("require")?;
        let db = require.call::<Value>("simscript.db");
        let source = c.require("stellar.script.source")?;
        if let Ok(Value::Table(db)) = db {
            let fs: Value = db.get("fs")?;
            if truthy(&fs) {
                let files: Table = source.get::<Function>("files")?.call((fs.clone(), folder, "txt"))?;
                let parse: Function = source.get("parse")?;
                let templates = folder == "common/component_templates" || folder == "common/section_templates";
                for file in files.sequence_values::<Value>() {
                    let tree: Value = parse.call((fs.clone(), file?))?;
                    let tree = match tree {
                        Value::Table(t) => V::T(t),
                        _ => continue,
                    };
                    for e in c.entries(&tree)? {
                        let Some(k) = e.key.clone() else { continue };
                        if e.text.is_some() {
                            continue;
                        }
                        if templates {
                            if let Some(key) = c.dfield(&e.value, "key")?.text() {
                                l.push(Tpl { key: Rc::from(unq(key)), kind: k, block: e.value });
                            }
                        } else {
                            l.push(Tpl { key: k.clone(), kind: k, block: e.value });
                        }
                    }
                }
            }
        }
        let l = Rc::new(l);
        self.ordered.borrow_mut().insert(folder.to_string(), l.clone());
        Ok(l)
    }

    /// the country's technologies, as a set
    fn techs(&self, c: &C, country: f64) -> R<HashSet<String>> {
        let co = c.obj("country", country)?;
        let ts = if co.truthy() { c.field(&co, "tech_status")? } else { V::Nil };
        let mut s = HashSet::new();
        for t in c.fields(&ts, "technology")? {
            if let V::Str(t) = t {
                s.insert(unq(&t).to_string());
            }
        }
        Ok(s)
    }

    fn researched(&self, c: &C, block: &V, have: &HashSet<String>) -> R<bool> {
        for t in names(c, block, "prerequisites")? {
            if !have.contains(&*t) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // --- designs -------------------------------------------------------------------------------

    fn collection(&self, c: &C, country: Option<f64>) -> R<V> {
        let co = c.obj_of("country", country)?;
        if !co.truthy() {
            return Ok(V::Nil);
        }
        let mut sdc = c.field(&co, "ship_design_collection")?;
        if !sdc.is_block() {
            sdc = c.child(&co, "ship_design_collection")?;
        }
        let l = c.field(&sdc, "ship_design")?;
        if l.is_block() {
            Ok(l)
        } else {
            c.child(&sdc, "ship_design")
        }
    }

    fn design_stages(&self, c: &C, did: Option<f64>) -> R<Vec<V>> {
        let d = c.obj_of("ship_design", did)?;
        let gs = if d.truthy() { c.field(&d, "growth_stages")? } else { V::Nil };
        let mut out = Vec::new();
        for b in c.blocks(&gs)? {
            out.push(c.field(&b, "ship_size")?.unq());
        }
        Ok(out)
    }

    /// CCountry::FindRandomShipDesignFromSize (0x2373280): every (design, stage) of the country's
    /// ship_design_collection, in order, whose stage has the size; one draw of the game's
    /// generator picks list[draw % n] when there is any; the stage is not kept (stage 0) [V]
    fn find_random(&self, c: &C, country: Option<f64>, size: &V) -> R<Option<f64>> {
        let mut list = Vec::new();
        for x in c.list(&self.collection(c, country)?)? {
            let did = crate::world::lua_tonumber(x.as_bytes());
            for s in self.design_stages(c, did)? {
                if s.lua_eq(size) {
                    if let Some(d) = did {
                        list.push(d);
                    }
                }
            }
        }
        if list.is_empty() {
            return Ok(None);
        }
        let r = self.ob.draw(c)?;
        Ok(Some(list[pick(r, list.len())]))
    }

    /// the section of a size and slot: the highest ai_weight (weight, 1 without one), the first of
    /// equals [I]
    fn section_for(&self, c: &C, size: &str, slot: &str) -> R<Option<Tpl>> {
        let mut best: Option<(Tpl, f64)> = None;
        for t in self.ordered(c, "common/section_templates")?.iter() {
            if c.dfield(&t.block, "ship_size")?.unq().eq_str(size) && c.dfield(&t.block, "fits_on_slot")?.unq().eq_str(slot) {
                let aw = c.dfield(&t.block, "ai_weight")?;
                let w = if aw.is_block() { c.dfield(&aw, "weight")?.num().unwrap_or(1.0) } else { 1.0 };
                if best.as_ref().is_none_or(|(_, bw)| w > *bw) {
                    best = Some((t.clone(), w));
                }
            }
        }
        Ok(best.map(|(t, _)| t))
    }

    /// a component's `potential` for a design of a size and class: is_ship_size / is_ship_class
    /// against the design, `from` / `owner` blocks in the country's scope (the script layer),
    /// scripted triggers expanded, AND / OR / NOT / NOR / NAND; a trigger it does not know about a
    /// ship fails [I]
    fn probe(&self, c: &C, block: &V, p: &P) -> R<bool> {
        for x in c.entries(block)? {
            if x.key.is_some() && !self.probe_stmt(c, &x, p)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn probe_stmt(&self, c: &C, x: &super::lw::En, p: &P) -> R<bool> {
        let key = x.key.clone().unwrap_or_else(|| Rc::from(""));
        let k = key.to_ascii_lowercase();
        let v: Option<&str> = x.text.as_deref().map(unq);
        match k.as_str() {
            "is_ship_size" => return Ok(v == Some(p.size.as_str())),
            "is_ship_class" => return Ok(matches!((v, &p.class), (Some(a), V::Str(b)) if a == &**b)),
            "always" => return Ok(v == Some("yes")),
            _ => {}
        }
        if x.text.is_none() {
            match k.as_str() {
                "or" => {
                    for y in c.entries(&x.value)? {
                        if y.key.is_some() && self.probe_stmt(c, &y, p)? {
                            return Ok(true);
                        }
                    }
                    return Ok(false);
                }
                "and" => return self.probe(c, &x.value, p),
                "not" => return Ok(!self.probe(c, &x.value, p)?),
                "nor" => {
                    for y in c.entries(&x.value)? {
                        if y.key.is_some() && self.probe_stmt(c, &y, p)? {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                "nand" => return Ok(!self.probe(c, &x.value, p)?),
                "hidden_trigger" => return self.probe(c, &x.value, p),
                "from" | "owner" => {
                    let (Some(eval), Some(country)) = (eval_of(c)?, p.country) else { return Ok(false) };
                    let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope(&eval, "country", country)?)?;
                    let Value::Function(trigger) = eval.get::<Value>("trigger")? else { return Ok(false) };
                    return Ok(match trigger.call::<Value>((c.lv(&x.value)?, ctx)) {
                        Ok(r) => truthy(&r),
                        Err(_) => false,
                    });
                }
                _ => {}
            }
        }
        let Some(eval) = eval_of(c)? else { return Ok(false) };
        let internal: Table = eval.get("_internal")?;
        let db: Value = internal.get("db")?;
        let Value::Table(db) = db else { return Ok(false) };
        let st: Table = db.get("scripted_triggers")?;
        let def: Value = st.get(&*key)?;
        if truthy(&def) && (v == Some("yes") || v == Some("no")) {
            if let Value::Function(instance) = db.get::<Value>("instance")? {
                if let Ok(Value::Table(body)) = instance.call::<Value>(("trigger", def, &*key, c.lua.create_table()?)) {
                    return Ok(self.probe(c, &V::T(body), p)? == (v == Some("yes")));
                }
            }
        }
        Ok(false)
    }

    fn potential_ok(&self, c: &C, b: &V, p: &P) -> R<bool> {
        if c.dfield(b, "hidden")?.eq_str("yes") {
            return Ok(false);
        }
        let pot = c.dfield(b, "potential")?;
        if !pot.is_block() {
            return Ok(true);
        }
        self.probe(c, &pot, p)
    }

    /// the component's ai_weight (`weight`, else `base`, 1 without one); the designer leaves out
    /// the components of weight 0 (EMPTY_DRIVE: base = 0) [I]
    fn ai_weight(&self, c: &C, b: &V) -> R<f64> {
        let aw = c.dfield(b, "ai_weight")?;
        if !aw.is_block() {
            return Ok(1.0);
        }
        if let Some(w) = c.dfield(&aw, "weight")?.num() {
            return Ok(w);
        }
        Ok(c.dfield(&aw, "base")?.num().unwrap_or(1.0))
    }

    /// the best researched component of a set for a size: of the size's family, else of no family,
    /// the highest ai_weight, the later (higher tier) of equals [I]
    fn required_for(&self, c: &C, set: &str, size: &str, have: &HashSet<String>, p: &P) -> R<Option<Rc<str>>> {
        let fam = family_of(size);
        let mut pick_: Option<(Rc<str>, f64)> = None;
        let mut generic: Option<(Rc<str>, f64)> = None;
        for t in self.ordered(c, "common/component_templates")?.iter() {
            if c.dfield(&t.block, "component_set")?.unq().eq_str(set) && self.researched(c, &t.block, have)? && self.potential_ok(c, &t.block, p)? {
                let kf = key_family(&t.key);
                let w = self.ai_weight(c, &t.block)?;
                if w > 0.0 {
                    if kf == Some(fam) {
                        if pick_.as_ref().is_none_or(|(_, pw)| w >= *pw) {
                            pick_ = Some((t.key.clone(), w));
                        }
                    } else if kf.is_none() && generic.as_ref().is_none_or(|(_, gw)| w >= *gw) {
                        generic = Some((t.key.clone(), w));
                    }
                }
            }
        }
        Ok(pick_.or(generic).map(|(k, _)| k))
    }

    /// the components of a weapon slot (its template's size: small_turret -> small): the first
    /// researched weapon of that size with prerequisites (the start's mass drivers) [I]
    fn weapon_for(&self, c: &C, slot_template: &str, have: &HashSet<String>, p: &P) -> R<Option<Rc<str>>> {
        let sz = slot_size(slot_template);
        for t in self.ordered(c, "common/component_templates")?.iter() {
            if &*t.kind != "weapon_component_template" {
                continue;
            }
            let s = c.dfield(&t.block, "size")?.unq();
            let same = match sz {
                Some(sz) => s.eq_str(sz),
                None => s.is_nil(),
            };
            if same && !names(c, &t.block, "prerequisites")?.is_empty() && self.researched(c, &t.block, have)? && self.potential_ok(c, &t.block, p)? {
                return Ok(Some(t.key.clone()));
            }
        }
        Ok(None)
    }

    fn utility(&self, c: &C, kind: &str, size: &str, have: &HashSet<String>, p: &P) -> R<Option<String>> {
        let key = format!("{}_{kind}_1", size.to_ascii_uppercase());
        for t in self.ordered(c, "common/component_templates")?.iter() {
            if *t.key == *key {
                return Ok(if self.researched(c, &t.block, have)? && self.potential_ok(c, &t.block, p)? { Some(key) } else { None });
            }
        }
        Ok(None)
    }

    fn comp(&self, c: &C, slot: &V, template: &str) -> R<V> {
        let comp = c.new_block()?;
        c.append_q(&comp, "slot", slot, true)?;
        c.append_q(&comp, "template", &V::s(template), true)?;
        Ok(comp)
    }

    /// `designs.default(country, size)` -> design id: CCountry::CreateAndAddDefaultShipDesign, the
    /// start's design of a size (see the head of the file), in the country's collection
    fn default(&self, c: &C, country: Option<f64>, size: &str) -> R<Option<f64>> {
        let Some(sd) = c.def("common/ship_sizes", size)? else { return Ok(None) };
        let sdb = c.get(&sd, "block")?;
        let have = match country {
            Some(n) => self.techs(c, n)?,
            None => HashSet::new(),
        };
        let co = c.obj_of("country", country)?;
        let class = c.dfield(&sdb, "class")?.unq();
        let p = P { size: size.to_string(), class: if class.truthy() { class } else { V::s("shipclass_military") }, country };
        let gs = c.new_block()?;
        c.append_q(&gs, "ship_size", &V::s(size), true)?;
        let slots = c.dfield(&sdb, "section_slots")?;
        let slot_entries = if slots.is_block() { c.entries(&slots)? } else { Vec::new() };
        for e in slot_entries {
            let Some(slot) = e.key.as_deref().map(unq) else { continue };
            let Some(t) = self.section_for(c, size, slot)? else { continue };
            let sec = c.new_block()?;
            c.append_q(&sec, "template", &V::Str(t.key.clone()), true)?;
            c.append_q(&sec, "slot", &V::s(slot), true)?;
            for cs in c.fields(&t.block, "component_slot")? {
                if cs.is_block() {
                    let sname = c.field(&cs, "name")?.unq();
                    let stemp = c.field(&cs, "template")?.unq();
                    let w = match stemp.text() {
                        Some(st) => self.weapon_for(c, st, &have, &p)?,
                        None => None,
                    };
                    if let (true, Some(w)) = (sname.truthy(), w) {
                        let comp = self.comp(c, &sname, &w)?;
                        c.append(&sec, "component", &comp)?;
                    }
                }
            }
            for sz in ["small", "medium", "large"] {
                let n = c.dfield(&t.block, &format!("{sz}_utility_slots"))?.num().unwrap_or(0.0);
                let mut i = 1.0;
                while i <= n {
                    let mut which = if i == 2.0 { self.utility(c, "SHIELD", sz, &have, &p)? } else { None };
                    if which.is_none() {
                        which = self.utility(c, "ARMOR", sz, &have, &p)?;
                    }
                    if let Some(w) = which {
                        let slot = format!("{}_UTILITY_{}", sz.to_ascii_uppercase(), crate::world::lua_tostring(i));
                        let comp = self.comp(c, &V::s(&slot), &w)?;
                        c.append(&sec, "component", &comp)?;
                    }
                    i += 1.0;
                }
            }
            let aux = c.dfield(&t.block, "aux_utility_slots")?.num().unwrap_or(0.0);
            let mut i = 1.0;
            while i <= aux {
                let which = "REACTOR_BOOSTER_1";
                let mut ok = false;
                for x in self.ordered(c, "common/component_templates")?.iter() {
                    if &*x.key == which {
                        ok = self.researched(c, &x.block, &have)?;
                        break;
                    }
                }
                if ok {
                    let slot = format!("AUX_UTILITY_{}", crate::world::lua_tostring(i));
                    let comp = self.comp(c, &V::s(&slot), which)?;
                    c.append(&sec, "component", &comp)?;
                }
                i += 1.0;
            }
            c.append(&gs, "section", &sec)?;
        }
        for set in c.fields(&sdb, "required_component_set")? {
            if let V::Str(set) = set {
                if let Some(key) = self.required_for(c, unq(&set), size, &have, &p)? {
                    c.append_q(&gs, "required_component", &V::Str(key), true)?;
                }
            }
        }
        let d = c.new_block()?;
        let nm = c.new_block()?;
        c.append_q(&nm, "key", &V::s(&format!("NAME_{size}")), true)?;
        c.append(&d, "name", &nm)?;
        c.append(&d, "auto_gen_design", &V::s("yes"))?;
        c.append(&d, "upgrade_ship_components", &V::s("yes"))?;
        let gc = if co.truthy() { c.field(&co, "graphical_culture")? } else { V::Nil };
        if gc.truthy() {
            c.append_q(&d, "graphical_culture", &gc.unq(), true)?;
        }
        c.append(&d, "growth_stages", &one_block(c, &gs)?)?;
        let did = self.ob.create(c, "ship_design", &d)?;
        let l = self.collection(c, country)?;
        if l.truthy() {
            c.append_value(&l, &V::Num(did))?;
        }
        let made: Option<f64> = self.designs.get("made")?;
        self.designs.set("made", made.unwrap_or(0.0) + 1.0)?;
        Ok(Some(did))
    }

    /// `designs.global(name)` -> design id: a design of common/global_ship_designs, made in the
    /// ship_design store when first asked for (CShipDesignManager::GetOrCreateGlobalShipDesign) [V
    /// for the lookup; the store form as the 2200.01.11 save's global designs: name, growth_stages]
    fn global(&self, c: &C, name: &str) -> R<Option<f64>> {
        if let Some(d) = self.global_ids.borrow().get(name) {
            return Ok(Some(*d));
        }
        for did in c.all("ship_design")? {
            let d = c.obj("ship_design", did)?;
            let k = if d.truthy() { c.path(&d, &["name", "key"])? } else { V::Nil };
            if k.truthy() && k.unq().eq_str(name) {
                self.global_ids.borrow_mut().insert(name.to_string(), did);
                return Ok(Some(did));
            }
        }
        for t in self.ordered(c, "common/global_ship_designs")?.iter() {
            if &*t.kind == "ship_design" && c.dfield(&t.block, "name")?.unq().eq_str(name) {
                let d = c.new_block()?;
                let nm = c.new_block()?;
                c.append_q(&nm, "key", &V::s(name), true)?;
                c.append(&d, "name", &nm)?;
                for k in ["is_special_buildable"] {
                    let v = c.dfield(&t.block, k)?;
                    if v.truthy() {
                        c.append(&d, k, &v)?;
                    }
                }
                let gs = c.new_block()?;
                for e in c.entries(&t.block)? {
                    let Some(k) = e.key.as_deref() else { continue };
                    if k == "ship_size" || k == "section" || k == "required_component" {
                        match &e.text {
                            Some(tx) => c.append_q(&gs, k, &V::s(unq(tx)), true)?,
                            None => c.append_q(&gs, k, &e.value, k == "ship_size")?,
                        };
                    }
                }
                c.append(&d, "growth_stages", &one_block(c, &gs)?)?;
                let did = self.ob.create(c, "ship_design", &d)?;
                self.global_ids.borrow_mut().insert(name.to_string(), did);
                return Ok(Some(did));
            }
        }
        Ok(None)
    }

    // --- fleets --------------------------------------------------------------------------------

    fn create_ship(&self, ob: &Ob, c: &C, t: &Table) -> R<Value> {
        let fidv: Value = t.get("fleet")?;
        let fid = idn(&c.v(fidv.clone()));
        let f = c.obj_of("fleet", fid)?;
        if !f.truthy() {
            return ob.skipped("create_ship", "no fleet");
        }
        let fid = fid.unwrap_or(f64::NAN);
        let countryv = c.index("fleet_owner", fid)?;
        // a fleet without an owner (its owner a country the script did not make) gets no ship [I:
        // the game makes it with the null country]
        if !countryv.truthy() {
            return ob.skipped("create_ship", "no owner");
        }
        let country = idn(&countryv);
        let global = tv(c, t, "global")?;
        let size = tv(c, t, "size")?;
        let mut did: Value = Value::Nil;
        if global.truthy() {
            let name = match &global {
                V::Str(s) => s.to_string(),
                V::Num(n) => crate::world::lua_tostring(*n),
                _ => String::new(),
            };
            if let Some(d) = self.global(c, &name)? {
                did = Value::Number(d);
            }
        } else if size.truthy() {
            let mut d = self.find_random(c, country, &size)?;
            if d.is_none() {
                // NUtil::CanBuildShipOfSize then CreateAndAddDefaultShipDesign, and the pick again:
                // the AI's designer (engine.ai.designer: CCountry::CreateShipDesign) when it is
                // there, else the stand-in
                let require: Function = c.lua.globals().get("require")?;
                let designer = require.call::<Value>("engine.ai.designer");
                let made = match designer {
                    Ok(Value::Table(dz)) if truthy(&dz.get::<Value>("design_for")?) => {
                        let f: Function = dz.get("design_for")?;
                        first(f.call::<MultiValue>((c.lv(&countryv)?, c.lv(&size)?))?)
                    }
                    _ => match size.text() {
                        Some(s) => self.default(c, country, s)?.map_or(Value::Nil, Value::Number),
                        None => Value::Nil,
                    },
                };
                if truthy(&made) {
                    d = self.find_random(c, country, &size)?;
                }
            }
            if let Some(d) = d {
                did = Value::Number(d);
            }
        } else {
            let design: Value = t.get("design")?;
            if truthy(&design) {
                did = design;
            }
        }
        if !truthy(&did) {
            return ob.skipped("create_ship", "no design");
        }
        let stage: Value = t.get("stage")?;
        let stage = if truthy(&stage) { stage } else { Value::Number(0.0) };
        let a = c.lua.create_table()?;
        a.set("country", c.lv(&countryv)?)?;
        a.set("design", did)?;
        a.set("stage", stage)?;
        a.set("fleet", fidv.clone())?;
        let r: MultiValue = self.create.get::<Function>("ship")?.call(a)?;
        let mut r = r.into_iter();
        let sid = r.next().unwrap_or(Value::Nil);
        let info = r.next().unwrap_or(Value::Nil);
        if !truthy(&sid) {
            return ob.skipped("create_ship", "not made");
        }
        let s = c.obj_of("ships", idn(&c.v(sid.clone())))?;
        let sl = c.lv(&s)?;
        // the effect's own name
        let tname: Value = t.get("name")?;
        if c.v(tname.clone()).eq_str("random") {
            let r: MultiValue = self.create.get::<Function>("ship_name")?.call((c.lv(&countryv)?, info.clone()))?;
            let mut r = r.into_iter();
            let mut name = r.next().unwrap_or(Value::Nil);
            let key = r.next().unwrap_or(Value::Nil);
            if !matches!(t.get::<Value>("prefix")?, Value::Boolean(false)) {
                let co = c.obj_of("country", country)?;
                let prefix = if co.truthy() { c.field(&co, "ship_prefix")? } else { V::Nil };
                if prefix.is_block() && c.field(&prefix, "key")?.truthy() {
                    let pb = c.new_block()?;
                    c.append_q(&pb, "key", &V::s("PREFIX_NAME_FORMAT"), true)?;
                    let v1 = c.new_block()?;
                    c.append_q(&v1, "key", &V::s("NAME"), true)?;
                    wraw(c, "append", (c.lv(&v1)?, "value", name))?;
                    let v2 = c.new_block()?;
                    c.append_q(&v2, "key", &V::s("PREFIX"), true)?;
                    c.append(&v2, "value", &prefix)?;
                    let vars = c.lua.create_table()?;
                    vars.raw_set(1, c.lv(&v1)?)?;
                    vars.raw_set(2, c.lv(&v2)?)?;
                    c.append(&pb, "variables", &V::T(vars))?;
                    name = c.lv(&pb)?;
                }
            }
            self.create.get::<Function>("add_ship_name")?.call::<()>((c.lv(&countryv)?, key))?;
            let mut e = first(wraw(c, "token_entry", (sl.clone(), "name"))?);
            if !truthy(&e) {
                e = first(wraw(c, "entry", (sl.clone(), "name"))?);
            }
            if truthy(&e) {
                wraw(c, "set_entry", (sl.clone(), e, name))?;
            }
        } else if c.v(tname.clone()).is_block() {
            let e = first(wraw(c, "entry", (sl.clone(), "name"))?);
            if truthy(&e) {
                wraw(c, "set_entry", (sl.clone(), e, tname))?;
            }
        } else if matches!(tname, Value::Nil) && truthy(&t.get::<Value>("unnamed")?) {
            let e = first(wraw(c, "entry", (sl.clone(), "name"))?);
            if truthy(&e) {
                wraw(c, "remove_entry", (sl.clone(), e))?;
            }
        }
        // the fleet's place: the ship at the fleet's coordinate (CFleet::AddShip ->
        // ResetToCoordinate)
        let mmc = c.path(&f, &["movement_manager", "coordinate"])?;
        if mmc.is_block() {
            ship_at(c, &s, &mmc)?;
        }
        self.create.get::<Function>("add_ship")?.call::<MultiValue>((fidv, sid.clone()))?;
        // the first ship: CFleet::SetIsCivilian (properties civilian, stance evasive)
        let civilian = match &info {
            Value::Table(i) => truthy(&i.get::<Value>("civilian")?),
            _ => false,
        };
        if c.list(&c.field(&f, "ships")?)?.len() == 1 && civilian {
            let props = c.field(&f, "properties")?;
            if props.is_block() && c.field(&props, "civilian")?.is_nil() {
                c.insert(&props, 1, "civilian", &V::s("yes"))?;
            }
            c.set(&f, "fleet_stance", &V::s("evasive"))?;
        }
        ob.applied("create_ship", sid)
    }

    /// set_location of a fleet: t = { id (fleet), target = { kind, id }, distance, angle,
    /// random_angle, direction } (CSetLocationEffect::ExecuteActual 0x36eb4e0) [V]:
    ///   Path A (a planet target, no distance/angle/direction): CPlanet::EnterOrbit with teleport,
    ///     the formation angle the angle to the planet; OnEnteredOrbit's three draws;
    ///   Path B: the target's place moved by distance at the angle (random: one draw,
    ///     (r % 100000) / 1e5 x 360 degrees), the fleet teleported there;
    ///   both: CGalacticObject::MakeContactOnFleetEntered, two draws, on_entering_system_fleet
    ///   (this = the fleet, from = the system).
    fn set_location(&self, ob: &Ob, c: &C, t: &Table) -> R<Value> {
        let idv = tv(c, t, "id")?;
        let f = c.obj_of("fleet", idn(&idv))?;
        if !f.truthy() {
            return ob.skipped("set_location", "not a fleet");
        }
        let id = idn(&idv).unwrap_or(f64::NAN);
        let target = tv(c, t, "target")?;
        let tk = sub(c, &target, "kind")?;
        let tid = sub(c, &target, "id")?;
        let sysv: Value = self.rt.get::<Function>("system_of")?.call((c.lv(&tk)?, c.lv(&tid)?))?;
        let sys = c.v(sysv);
        if !sys.truthy() {
            return ob.skipped("set_location", "no system");
        }
        let path = c.require("engine.fleets.path")?;
        let ptext: Function = path.get("text")?;
        let distance = tv(c, t, "distance")?;
        let angle = tv(c, t, "angle")?;
        let random_angle = tv(c, t, "random_angle")?;
        let direction = tv(c, t, "direction")?;
        let num_or0 = |c: &C, v: &V, what: &str| -> R<f64> {
            let _ = c;
            if v.truthy() {
                need_num(v, what)
            } else {
                Ok(0.0)
            }
        };
        let xy = |c: &C, o: &V| -> R<(f64, f64)> {
            let pc = if o.truthy() { c.field(o, "coordinate")? } else { V::Nil };
            if !pc.truthy() {
                return Ok((0.0, 0.0));
            }
            Ok((c.field(&pc, "x")?.num().unwrap_or(0.0), c.field(&pc, "y")?.num().unwrap_or(0.0)))
        };
        if tk.eq_str("planet") && !distance.truthy() && !angle.truthy() && !random_angle.truthy() && !direction.truthy() {
            let r: MultiValue = self.create.get::<Function>("enter_orbit")?.call((c.lv(&idv)?, "planet", c.lv(&tid)?))?;
            let at = r.into_iter().nth(1).unwrap_or(Value::Nil);
            if let Value::Table(at) = at {
                let p = c.obj_of("planet", idn(&tid))?;
                let (px, py) = xy(c, &p)?;
                let formation = c.path(&f, &["movement_manager", "formation"])?;
                if formation.is_block() {
                    let ax: f64 = at.get("x")?;
                    let ay: f64 = at.get("y")?;
                    let a = (-(px * 100000.0 - ax)).atan2(py * 100000.0 - ay);
                    let text: Value = ptext.call((a * 100000.0 + 0.5).floor())?;
                    c.set(&formation, "angle", &c.v(text))?;
                }
            }
        } else {
            let o = match tk.text() {
                Some(k) => c.obj_of(k, idn(&tid))?,
                None => V::Nil,
            };
            let (mut x, mut y) = xy(c, &o)?;
            let mut deg = num_or0(c, &angle, "angle")?;
            if random_angle.truthy() {
                let r = ob.draw(c)?;
                deg = super::scope_random::lua_mod(r, 100000.0) / 100000.0 * 360.0;
            } else if direction.truthy() {
                let star = match self.rt.get::<Value>("star_planet")? {
                    Value::Function(sp) => c.v(sp.call::<Value>(c.lv(&sys)?)?),
                    _ => V::Nil,
                };
                let sp = if star.truthy() { c.obj_of("planet", idn(&star))? } else { V::Nil };
                let (sx, sy) = xy(c, &sp)?;
                let base = (sy - y).atan2(sx - x) * (180.0 / std::f64::consts::PI);
                deg = base + num_or0(c, &angle, "angle")? + if direction.eq_str("in_system") { 180.0 } else { 0.0 };
            }
            let a = deg * (std::f64::consts::PI / 180.0);
            let d = num_or0(c, &distance, "distance")?;
            y -= d * a.sin();
            x -= d * a.cos();
            let mm = c.field(&f, "movement_manager")?;
            let mc = if mm.is_block() { c.field(&mm, "coordinate")? } else { V::Nil };
            if mc.is_block() {
                c.set(&mc, "x", &V::Num(x))?;
                c.set(&mc, "y", &V::Num(y))?;
                c.set(&mc, "origin", &sys)?;
            }
            let formation = if mm.is_block() { c.field(&mm, "formation")? } else { V::Nil };
            if formation.is_block() {
                let text: Value = ptext.call((a * 100000.0 + 0.5).floor())?;
                c.set(&formation, "angle", &c.v(text))?;
            }
            let g = c.obj_of("galactic_object", idn(&sys))?;
            if g.truthy() {
                let l = ob.list_of(c, &g, "fleet_presence")?;
                c.append_value(&l, &idv)?;
            }
        }
        // the fleet's ships at its place
        let mc = c.path(&f, &["movement_manager", "coordinate"])?;
        for x in c.list(&c.field(&f, "ships")?)? {
            let s = c.obj_of("ships", crate::world::lua_tonumber(x.as_bytes()))?;
            ship_at(c, &s, &mc)?;
        }
        let cc = c.path(&f, &["combat", "coordinate"])?;
        if cc.is_block() {
            c.set(&cc, "origin", &sys)?;
        }
        ob.draw(c)?;
        ob.draw(c)?;
        if let Some(eval) = eval_of(c)? {
            let this = scope(&eval, "fleet", id)?;
            let from = scope(&eval, "system", sys.num().unwrap_or(f64::NAN))?;
            ob.on_action(c, "on_entering_system_fleet", this, from)?;
        }
        ob.applied("set_location", Value::Nil)
    }
}

fn opt(v: Option<f64>) -> R<MultiValue> {
    Ok(MultiValue::from_vec(vec![v.map_or(Value::Nil, Value::Number)]))
}

/// A string argument as the Lua's concatenation takes it (a number as tostring gives it).
fn text_arg(c: &C, v: Value) -> Option<String> {
    match c.v(v) {
        V::Str(s) => Some(s.to_string()),
        V::Num(n) => Some(crate::world::lua_tostring(n)),
        _ => None,
    }
}

/// The Lua module (`engine.script.objects_fleets`): `fleets`, with `fleets.designs`.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let require: Function = lua.globals().get("require")?;
    let create: Table = require.call("engine.fleets.create")?;
    let m = lua.create_table()?;
    ob.m.set("fleets", m.clone())?;
    let designs = lua.create_table()?;
    m.set("designs", designs.clone())?;
    let rt: Table = require.call("engine.script.runtime")?;
    let fl = Rc::new(Fl {
        ob: ob.clone(),
        create,
        rt,
        designs: designs.clone(),
        ordered: RefCell::new(HashMap::new()),
        global_ids: RefCell::new(HashMap::new()),
    });

    {
        let s = fl.clone();
        designs.set(
            "find_random",
            lua.create_function(move |lua, a: MultiValue| {
                let c = s.ob.cx(lua)?;
                let country = idn(&c.v(arg(&a, 0)));
                let size = c.v(arg(&a, 1));
                opt(s.find_random(&c, country, &size)?)
            })?,
        )?;
    }
    {
        let s = fl.clone();
        designs.set(
            "default",
            lua.create_function(move |lua, a: MultiValue| {
                let c = s.ob.cx(lua)?;
                let country = idn(&c.v(arg(&a, 0)));
                match text_arg(&c, arg(&a, 1)) {
                    Some(size) => opt(s.default(&c, country, &size)?),
                    None => opt(None),
                }
            })?,
        )?;
    }
    {
        let s = fl.clone();
        designs.set(
            "global",
            lua.create_function(move |lua, a: MultiValue| {
                let c = s.ob.cx(lua)?;
                match text_arg(&c, arg(&a, 0)) {
                    Some(name) => opt(s.global(&c, &name)?),
                    None => opt(None),
                }
            })?,
        )?;
    }

    // CGameState::CreateNewFleet (0x1b46d90) and CCreateFleet::SetUpFleet (0x36e6340): no owner,
    // the name when one is given (an empty one is named by its first ship: CFleet::CreateName), the
    // settings mask when not the default (the save's `settings = { }` block) [V]
    {
        let s = fl.clone();
        ob.register(lua, "create_fleet", move |ob, c, t| {
            let fid: Value = first(s.create.get::<Function>("fleet")?.call::<MultiValue>(c.lua.create_table()?)?);
            if !truthy(&fid) {
                return ob.skipped("create_fleet", "not made");
            }
            let f = c.obj_of("fleet", idn(&c.v(fid.clone())))?;
            let name: Value = t.get("name")?;
            if truthy(&name) {
                wraw(c, "insert", (c.lv(&f)?, 1, "name", name))?;
            }
            if let Value::Table(settings) = t.get::<Value>("settings")? {
                if settings.raw_len() > 0 {
                    let sb = c.new_block()?;
                    let sbl = c.lv(&sb)?;
                    for kv in settings.sequence_values::<Table>() {
                        let kv = kv?;
                        wraw(c, "append", (sbl.clone(), kv.raw_get::<Value>(1)?, kv.raw_get::<Value>(2)?))?;
                    }
                    c.append(&f, "settings", &sb)?;
                }
            }
            ob.applied("create_fleet", fid)
        })?;
    }
    // set_owner on a fleet (CSetOwnerEffect 0x36e0a80 -> CFleet::ChangeOwner(country, 0, 6)): the
    // country's owned fleet (owner and controller), no draws for a fleet that is not a station [V]
    {
        let s = fl.clone();
        ob.register(lua, "set_fleet_owner", move |ob, c, t| {
            let idv = tv(c, &t, "id")?;
            let country = tv(c, &t, "country")?;
            let f = c.obj_of("fleet", idn(&idv))?;
            if !f.truthy() || !c.obj_of("country", idn(&country))?.truthy() {
                return ob.skipped("set_owner", "no fleet or country");
            }
            let id = idn(&idv).unwrap_or(f64::NAN);
            let old = c.index("fleet_owner", id)?;
            if old.lua_eq(&country) {
                return ob.applied("set_owner", Value::Nil);
            }
            if old.truthy() {
                let co = c.obj_of("country", idn(&old))?;
                let owned = if co.truthy() { c.path(&co, &["fleets_manager", "owned_fleets"])? } else { V::Nil };
                if owned.is_block() {
                    for e in c.entries(&owned)? {
                        if e.key.is_none() && e.text.is_none() && c.field(&e.value, "fleet")?.num() == Some(id) {
                            c.remove_entry(&owned, e.pos)?;
                            break;
                        }
                    }
                }
            }
            s.create.get::<Function>("add_owned_fleet")?.call::<MultiValue>((c.lv(&country)?, c.lv(&idv)?))?;
            ob.applied("set_owner", Value::Nil)
        })?;
    }
    // create_ship: t = { fleet, design (id) | size (random_existing_design) | global (a name),
    // name ("random" | a name block | nil), prefix, stage } (CCreateShipEffect::ExecuteActual
    // 0x36ed2a0) [V]: the country is the fleet's controller; the ship made (CreateNewShip: its own
    // name drawn), the effect's name over it (random: drawn again; given; none: empty), added to the
    // fleet (AddShip: two draws and on_ship_enter_fleet), the first ship making the fleet civilian
    // (evasive)
    {
        let s = fl.clone();
        ob.register(lua, "create_ship", move |ob, c, t| s.create_ship(ob, c, &t))?;
    }
    // set_fleet_stance (CSetFleetStanceEffect 0x37689a0 -> CFleet::SupportsFleetStance): evasive
    // not for a military fleet, aggressive not for a civilian one, an immobile fleet only passive [V]
    ob.register(lua, "set_fleet_stance", move |ob, c, t| {
        let f = c.obj_of("fleet", idn(&tv(c, &t, "id")?))?;
        if !f.truthy() {
            return ob.skipped("set_fleet_stance", "no fleet");
        }
        let props = c.field(&f, "properties")?;
        let civilian = props.is_block() && c.field(&props, "civilian")?.eq_str("yes");
        let mobile = props.is_block() && c.field(&props, "mobile")?.eq_str("yes");
        let class = c.field(&f, "ship_class")?.unq();
        let military = if class.truthy() { class.eq_str("shipclass_military") } else { true };
        let stance = tv(c, &t, "stance")?;
        if !mobile && !stance.eq_str("passive") {
            return ob.skipped("set_fleet_stance", "immobile");
        }
        if stance.eq_str("evasive") && military {
            return ob.skipped("set_fleet_stance", "military");
        }
        if stance.eq_str("aggressive") && civilian {
            return ob.skipped("set_fleet_stance", "civilian");
        }
        wraw(c, "set", (c.lv(&f)?, "fleet_stance", t.get::<Value>("stance")?))?;
        ob.applied("set_fleet_stance", Value::Nil)
    })?;
    {
        let s = fl.clone();
        ob.register(lua, "set_location", move |ob, c, t| s.set_location(ob, c, &t))?;
    }
    Ok(m)
}

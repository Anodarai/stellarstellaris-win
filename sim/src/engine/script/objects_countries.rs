//! `engine.script.objects_countries` in Rust: species, countries and planet ownership made by
//! script (create_species, create_country, create_colony, set_owner / set_controller /
//! set_capital on a planet), from the 4.5.2 Linux build (docs/script_objects.md "Countries and
//! species"). The guardians, enclaves and pre-FTL civilizations of a new game come from these.
//!
//! Not ported (each said where it applies): the government solver's random fill
//! (CGovernmentRestrictionsSolver, CalcRandomConfiguration), CTraitSet::Randomize's point budget,
//! the flag randomization (CEmpireFlag::Randomize), the AI block of a new country.
//!
//! Calls into the leaders domain go through `objects.leaders` (Lua fields, at call time).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, Lw, C, R, V};
use super::objects::{eval_of, idn, names, pick, quoted_list, rf, scope, text_is, truthy, tv, Ob, NO_ID};

struct Cn {
    ob: Rc<Ob>,
    /// the technologies with `start_tech = yes`, in database order (made once)
    start_techs: RefCell<Option<Vec<Rc<str>>>>,
}

fn key_block(c: &C, key: &V, vars: Option<V>) -> R<V> {
    let b = c.new_block()?;
    c.append_q(&b, "key", key, true)?;
    if let Some(v) = vars {
        c.append(&b, "variables", &v)?;
    }
    Ok(b)
}

fn var(c: &C, key: &str, value: &V) -> R<V> {
    let v = c.new_block()?;
    c.append_q(&v, "key", &V::s(key), true)?;
    c.append(&v, "value", value)?;
    Ok(v)
}

/// `{ x }`: a list of one block
fn one_block(c: &C, b: &V) -> R<V> {
    let t = c.lua.create_table()?;
    t.raw_set(1, c.lv(b)?)?;
    Ok(V::T(t))
}

/// `key_block("%ADJECTIVE%", { var("adjective", key_block(name)) })`
fn adjective(c: &C, name: &V) -> R<V> {
    let inner = key_block(c, name, None)?;
    let vars = one_block(c, &var(c, "adjective", &inner)?)?;
    key_block(c, &V::s("%ADJECTIVE%"), Some(vars))
}

fn or(v: V, d: V) -> V {
    if v.truthy() {
        v
    } else {
        d
    }
}

fn s_of(v: &V) -> Option<&str> {
    v.text()
}

impl Cn {
    /// `objects.leaders and objects.leaders.today_text() or "2200.01.01"`
    fn today_text(&self, c: &C) -> R<Value> {
        if self.ob.has_domain("leaders")? {
            let f = self.ob.domain_fn("leaders", "today_text")?.ok_or_else(|| mlua::Error::RuntimeError("attempt to call field 'today_text' (a nil value)".into()))?;
            let v: Value = f.call(())?;
            if truthy(&v) {
                return Ok(v);
            }
        }
        Ok(Value::String(c.lua.create_string("2200.01.01")?))
    }

    // --- species ------------------------------------------------------------------------------

    /// the species classes a random pick may take (`randomized` not no, `playable` not
    /// `always = no`); pre-FTL: also the classes with pre-FTL portraits; non-machine: not the
    /// MACHINE archetype [I]
    fn class_candidates(&self, c: &C, mode: &V) -> R<Vec<Rc<str>>> {
        let mut out = Vec::new();
        let restrict = mode.eq_str("random_non_machine") || mode.eq_str("random_pre_ftl");
        for (name, d) in self.ob.ordered_list(c, "common/species_classes")? {
            let b = c.get(&d, "block")?;
            let playable = c.dfield(&b, "playable")?;
            let never = playable.is_block() && c.dfield(&playable, "always")?.eq_str("no");
            let arch = c.dfield(&b, "archetype")?.unq();
            if !c.dfield(&b, "randomized")?.eq_str("no") && !never && !arch.eq_str("PRESAPIENT") && (!restrict || (!arch.eq_str("MACHINE") && !arch.eq_str("ROBOT"))) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// the portraits of a class (common/portrait_sets: the sets of species_class = class)
    fn class_portraits(&self, c: &C, class: &V, pre_ftl: bool) -> R<Vec<Rc<str>>> {
        let mut out = Vec::new();
        for (_, d) in self.ob.ordered_list(c, "common/portrait_sets")? {
            let b = c.get(&d, "block")?;
            if c.dfield(&b, "species_class")?.unq().lua_eq(class) {
                out.extend(names(c, &b, "portraits")?);
                if !pre_ftl {
                    out.extend(names(c, &b, "non_pre_ftl_portraits")?);
                }
            }
        }
        Ok(out)
    }

    /// the species names already taken
    fn used_names(&self, c: &C) -> R<HashSet<String>> {
        let mut s = HashSet::new();
        for sid in c.all("species_db")? {
            let o = c.obj("species_db", sid)?;
            if let Some(k) = c.path(&o, &["name", "key"])?.unq().text() {
                s.insert(k.to_string());
            }
        }
        Ok(s)
    }

    /// the species names of a class: (the entry's key, its block)
    fn class_names(&self, c: &C, class: &V) -> R<Vec<(Rc<str>, V)>> {
        for (name, d) in self.ob.ordered_list(c, "common/species_names")? {
            if class.eq_str(&name) {
                let mut out = Vec::new();
                for e in c.entries(&c.get(&d, "block")?)? {
                    if e.is_block() {
                        if let Some(k) = e.key.clone() {
                            out.push((k, e.value));
                        }
                    }
                }
                return Ok(out);
            }
        }
        Ok(Vec::new())
    }

    /// `countries.create_species(t)` -> species id: CCreateSpecies::ExecuteActual (0x36e2b00): the
    /// class (random: one draw over the candidates, CSpecies::GetRandomClass [I: uniform
    /// weights]), the name (random: one draw, the next unused name of the class's list from it,
    /// CSpecies::RandomizeName / TakeUnusedIndex), the portrait (random: one draw), the homeworld
    /// (its class the planet preference), the traits (random_traits: CTraitSet::Randomize, not
    /// ported; then the habitability trait of the homeworld's class, or one draw over the class
    /// preferences), in the species store (last_created_species)
    fn create_species(&self, c: &C, t: &Table) -> R<Option<f64>> {
        let ob = &self.ob;
        let mut class = tv(c, t, "class")?;
        if !class.truthy() || class.eq_str("random") || class.eq_str("random_pre_ftl") || class.eq_str("random_non_machine") {
            let cand = self.class_candidates(c, &class)?;
            if cand.is_empty() {
                return Ok(None);
            }
            class = V::Str(cand[pick(ob.draw(c)?, cand.len())].clone());
        }
        let Some(class_s) = s_of(&class).map(str::to_string) else {
            return Ok(None);
        };
        let Some(cb) = c.def("common/species_classes", &class_s)? else {
            return Ok(None);
        };
        let s = c.new_block()?;
        let mut name = tv(c, t, "name")?;
        let mut plural = tv(c, t, "plural")?;
        let mut data = V::Nil;
        let mut list = tv(c, t, "name_list")?;
        if !name.truthy() || name.eq_str("random") {
            let cn = self.class_names(c, &class)?;
            let used = self.used_names(c)?;
            let r = ob.draw(c)?;
            if !cn.is_empty() {
                let start = pick(r, cn.len());
                let mut chosen = &cn[start];
                for i in 0..cn.len() {
                    let x = &cn[(start + i) % cn.len()];
                    let n = c.dfield(&x.1, "name")?;
                    let n = if n.truthy() { n } else { V::s("") };
                    let taken = match n.unq() {
                        V::Str(k) => used.contains(&*k),
                        _ => false,
                    };
                    if !taken {
                        chosen = x;
                        break;
                    }
                }
                name = c.dfield(&chosen.1, "name")?.unq();
                plural = c.dfield(&chosen.1, "plural")?.unq();
                data = V::Str(chosen.0.clone());
                if !list.truthy() {
                    list = c.dfield(&chosen.1, "name_list")?.unq();
                }
            }
        }
        let unknown = V::s("SPEC_Unknown");
        c.append_q(&s, "name_list", &or(list, V::s("HUM1")), true)?;
        c.append(&s, "name", &key_block(c, &or(name.clone(), unknown.clone()), None)?)?;
        c.append(&s, "plural", &key_block(c, &or(plural, or(name.clone(), unknown.clone())), None)?)?;
        c.append(&s, "adjective", &adjective(c, &or(name, unknown))?)?;
        c.append_q(&s, "class", &class, true)?;
        let mut portrait = tv(c, t, "portrait")?;
        if !portrait.truthy() || portrait.eq_str("random") {
            let ps = self.class_portraits(c, &class, tv(c, t, "pre_ftl")?.truthy())?;
            let r = ob.draw(c)?;
            portrait = if ps.is_empty() { V::Nil } else { V::Str(ps[pick(r, ps.len())].clone()) };
        }
        if portrait.truthy() {
            c.append_q(&s, "portrait", &portrait, true)?;
        }
        let tr = c.new_block()?;
        let cbb = c.get(&cb, "block")?;
        let arch_trait = c.dfield(&cbb, "trait")?.unq();
        if arch_trait.truthy() {
            c.append_q(&tr, "trait", &arch_trait, true)?;
        }
        if let Value::Table(traits) = t.get::<Value>("traits")? {
            for x in traits.sequence_values::<Value>() {
                let x = c.v(x?);
                if x.eq_str("random_traits") {
                    continue;
                }
                if let Some(k) = x.text() {
                    if c.def("common/traits", k)?.is_some() {
                        c.append_q(&tr, "trait", &x, true)?;
                    }
                }
            }
        }
        let hw = tv(c, t, "homeworld")?;
        let pclass = if hw.truthy() {
            let p = c.obj_of("planet", idn(&hw))?;
            c.field(&p, "planet_class")?.unq()
        } else {
            V::Nil
        };
        let hab = pclass.text().map(|p| format!("trait_{p}_preference"));
        match hab {
            Some(h) if c.def("common/traits", &h)?.is_some() => {
                c.append_q(&tr, "trait", &V::s(&h), true)?;
            }
            _ => {
                // CTraitSet::RandomizeHabitabilityTrait: one draw [V]; over the habitability
                // traits [I]
                let mut habs = Vec::new();
                for (n, _) in self.ob.ordered_list(c, "common/traits")? {
                    if n.len() >= 20 && n.starts_with("trait_pc_") && n.ends_with("_preference") {
                        habs.push(n);
                    }
                }
                let r = ob.draw(c)?;
                if !habs.is_empty() {
                    c.append_q(&tr, "trait", &V::Str(habs[pick(r, habs.len())].clone()), true)?;
                }
            }
        }
        c.append(&s, "traits", &tr)?;
        let home = c.new_block()?;
        c.append(&home, "type", &V::s("planet"))?;
        c.append(&home, "reference", &or(hw, V::Num(NO_ID)))?;
        c.append(&s, "home_planet", &home)?;
        if data.truthy() {
            c.append_q(&s, "name_data", &data, true)?;
        }
        c.append(&s, "gender", &or(tv(c, t, "gender")?, V::s("not_set")))?;
        let sid = ob.create(c, "species_db", &s)?;
        ob.set_meta(c, "last_created_species_ref", Value::Number(sid))?;
        Ok(Some(sid))
    }

    // --- planets and colonies -----------------------------------------------------------------

    fn list_add(&self, c: &C, obj: &V, key: &str, v: f64) -> R<()> {
        let l = self.ob.list_of(c, obj, key)?;
        for x in c.list(&l)? {
            if text_is(&x, v) {
                return Ok(());
            }
        }
        c.append_value(&l, &V::Num(v))?;
        Ok(())
    }

    fn list_remove(&self, c: &C, obj: &V, key: &str, v: f64) -> R<()> {
        let l = if obj.truthy() { c.field(obj, key)? } else { V::Nil };
        if l.is_block() {
            c.remove_value(&l, &V::Num(v))?;
        }
        Ok(())
    }

    /// CGameState::CreateNewColony (0x1b46a30) -> CColony::Create: a colony of the planet
    fn create_colony_object(&self, c: &C, pid: f64) -> R<f64> {
        let p = c.obj("planet", pid)?;
        let b = c.new_block()?;
        c.append(&b, "pop_groups", &c.new_block()?)?;
        c.append_q(&b, "final_designation", &V::s("col_capital"), true)?;
        c.append(&b, "species_refs", &c.new_block()?)?;
        let car = c.new_block()?;
        c.append(&car, "type", &V::s("planet"))?;
        c.append(&car, "reference", &V::Num(pid))?;
        c.append(&b, "carrier", &car)?;
        let cid = self.ob.create(c, "colony", &b)?;
        c.set(&p, "colony", &V::Num(cid))?;
        let cp: Table = c.w.get("colony_planet")?;
        let pc: Table = c.w.get("planet_colony")?;
        cp.set(cid, pid)?;
        pc.set(pid, cid)?;
        Ok(cid)
    }

    fn planet_colony(&self, c: &C, pid: f64) -> R<Option<f64>> {
        Ok(c.index("planet_colony", pid)?.num())
    }

    /// CPlanet::SetOwner (0x2a628e0, settings 6): owner, original_owner, colonize_date, the colony
    /// made when there is none (CColony::SetOwner: three draws and on_colony_transfer, as from
    /// the null country [I: whether the explicit transfer repeats]), the country's owned and
    /// controlled lists
    fn set_planet_owner(&self, c: &C, pid: f64, country: f64) -> R<bool> {
        let ob = &self.ob;
        let p = c.obj("planet", pid)?;
        if !p.truthy() {
            return Ok(false);
        }
        let old = rf(&c.field(&p, "owner")?);
        if old == Some(country) {
            return Ok(true);
        }
        if c.field(&p, "original_owner")?.is_nil() {
            c.set(&p, "original_owner", &V::Num(country))?;
        }
        if c.field(&p, "colonize_date")?.is_nil() {
            let today = self.today_text(c)?;
            c.append_q(&p, "colonize_date", &c.v(today), true)?;
        }
        c.set(&p, "owner", &V::Num(country))?;
        let cid = match self.planet_colony(c, pid)? {
            Some(x) => x,
            None => self.create_colony_object(c, pid)?,
        };
        if let Some(old) = old {
            let oc = c.obj("country", old)?;
            if oc.truthy() {
                self.list_remove(c, &oc, "owned_planets", cid)?;
                self.list_remove(c, &oc, "controlled_colonies", cid)?;
            }
        }
        let nc = c.obj("country", country)?;
        if nc.truthy() {
            self.list_add(c, &nc, "owned_planets", cid)?;
        }
        // the planet index (planets_of)
        let planets_of: Table = c.w.get("planets_of")?;
        if let Some(old) = old {
            if let Value::Table(l) = planets_of.get::<Value>(old)? {
                let remove: Function = c.lua.globals().get::<Table>("table")?.get("remove")?;
                for i in (1..=l.raw_len()).rev() {
                    if let Value::Number(x) = l.raw_get::<Value>(i)? {
                        if x == pid {
                            remove.call::<()>((l.clone(), i))?;
                        }
                    }
                }
            }
        }
        let l = match planets_of.get::<Value>(country)? {
            Value::Table(l) => l,
            _ => {
                let l = c.lua.create_table()?;
                planets_of.set(country, l.clone())?;
                l
            }
        };
        l.raw_set(l.raw_len() + 1, pid)?;
        // CColony::SetOwner: three draws (this = the colony, from = the new owner, fromfrom = the
        // old)
        for _ in 0..3 {
            ob.draw(c)?;
        }
        if let Some(eval) = eval_of(c)? {
            ob.on_action(c, "on_colony_transfer", scope(&eval, "planet", pid)?, scope(&eval, "country", country)?)?;
        }
        Ok(true)
    }

    /// CPlanet::SetController (0x2a60b10): the controller, the country's controlled lists; a change
    /// from an old controller draws three and fires on_planet_occupied / returned (none for a
    /// fresh planet)
    fn set_planet_controller(&self, c: &C, pid: f64, country: f64) -> R<bool> {
        let ob = &self.ob;
        let p = c.obj("planet", pid)?;
        if !p.truthy() {
            return Ok(false);
        }
        let old = rf(&c.field(&p, "controller")?);
        c.set(&p, "controller", &V::Num(country))?;
        let cid = self.planet_colony(c, pid)?;
        if let Some(old) = old.filter(|o| *o != country) {
            let oc = c.obj("country", old)?;
            if oc.truthy() {
                self.list_remove(c, &oc, "controlled_planets", pid)?;
                if let Some(cid) = cid {
                    self.list_remove(c, &oc, "controlled_colonies", cid)?;
                }
            }
        }
        let nc = c.obj("country", country)?;
        if nc.truthy() {
            self.list_add(c, &nc, "controlled_planets", pid)?;
            if let Some(cid) = cid {
                self.list_add(c, &nc, "controlled_colonies", cid)?;
            }
        }
        if old.is_some_and(|o| o != country) {
            for _ in 0..3 {
                ob.draw(c)?;
            }
            let owner = rf(&c.field(&p, "owner")?);
            if let Some(eval) = eval_of(c)? {
                let name = if owner == Some(country) { "on_planet_returned" } else { "on_planet_occupied" };
                ob.on_action(c, name, scope(&eval, "planet", pid)?, scope(&eval, "country", country)?)?;
            }
        }
        Ok(true)
    }

    /// CCountry::SetCapital (0x2343490): capital = the colony; one draw for the old capital's
    /// designation update when there is one, one for the new; a change draws two more and fires
    /// on_capital_changed [V]
    fn set_capital(&self, c: &C, country: f64, cid: f64) -> R<bool> {
        let ob = &self.ob;
        let co = c.obj("country", country)?;
        if !co.truthy() {
            return Ok(false);
        }
        let old = rf(&c.field(&co, "capital")?);
        if let Some(old) = old {
            if c.obj("colony", old)?.truthy() {
                ob.draw(c)?;
            }
        }
        ob.draw(c)?;
        c.set(&co, "capital", &V::Num(cid))?;
        if old != Some(cid) {
            ob.draw(c)?;
            ob.draw(c)?;
            let pid = c.index("colony_planet", cid)?.num();
            if let (Some(eval), Some(pid)) = (eval_of(c)?, pid) {
                ob.on_action(c, "on_capital_changed", scope(&eval, "planet", pid)?, Value::Nil)?;
            }
        }
        Ok(true)
    }

    fn planet_of(&self, c: &C, kind: &V, id: &V) -> R<Option<f64>> {
        if kind.eq_str("planet") {
            return Ok(idn(id));
        }
        if kind.eq_str("colony") {
            return Ok(match idn(id) {
                Some(i) => c.index("colony_planet", i)?.num(),
                None => None,
            });
        }
        Ok(None)
    }

    // --- countries ----------------------------------------------------------------------------

    /// the country's start technologies (the technologies with `start_tech = yes`, as the
    /// generator's empires) [I for other types]
    fn techs_block(&self, c: &C) -> R<V> {
        if self.start_techs.borrow().is_none() {
            let mut l = Vec::new();
            for (n, d) in self.ob.ordered_list(c, "common/technology")? {
                if c.dfield(&c.get(&d, "block")?, "start_tech")?.eq_str("yes") {
                    l.push(n);
                }
            }
            *self.start_techs.borrow_mut() = Some(l);
        }
        let ts = c.new_block()?;
        let techs = self.start_techs.borrow().clone().unwrap_or_default();
        for t in techs {
            c.append_q(&ts, "technology", &V::Str(t), true)?;
            c.append(&ts, "level", &V::Num(1.0))?;
        }
        Ok(ts)
    }

    /// the ethics of `ethos = random`: CCountryEthos::ChooseRandomEthic draws (the solver's fill,
    /// not ported): one draw per ethic over the non-gestalt regular ethics until three ethic
    /// points [I]
    fn random_ethics(&self, c: &C) -> R<Vec<Rc<str>>> {
        let regular: Vec<Rc<str>> = self
            .ob
            .ordered_list(c, "common/ethics")?
            .into_iter()
            .map(|x| x.0)
            .filter(|k| !k.contains("fanatic") && &**k != "ethic_gestalt_consciousness")
            .collect();
        let mut out: Vec<Rc<str>> = Vec::new();
        for _ in 0..3 {
            if regular.is_empty() {
                break;
            }
            let k = regular[pick(self.ob.draw(c)?, regular.len())].clone();
            if !out.contains(&k) {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// an authority of `authority = random` (ChooseAuthorityForFilling): one draw over the
    /// authorities not for machines or hives [I]
    fn random_authority(&self, c: &C) -> R<Rc<str>> {
        let list: Vec<Rc<str>> = self
            .ob
            .ordered_list(c, "common/governments/authorities")?
            .into_iter()
            .map(|x| x.0)
            .filter(|k| !matches!(&**k, "auth_machine_intelligence" | "auth_hive_mind" | "auth_corporate"))
            .collect();
        if list.is_empty() {
            return Ok(Rc::from("auth_democratic"));
        }
        Ok(list[pick(self.ob.draw(c)?, list.len())].clone())
    }

    /// the texts of a Lua list of strings (`ipairs(t.x or {})`)
    fn strings(&self, c: &C, v: &Value) -> R<Vec<V>> {
        let mut out = Vec::new();
        if let Value::Table(l) = v {
            for x in l.sequence_values::<Value>() {
                out.push(c.v(x?));
            }
        }
        Ok(out)
    }

    /// `countries.create(t)` -> country id: CCreateCountry::ExecuteActual (0x3700620), in the
    /// game's order of what is ported: CreateNewCountry (the next index), the name, the species,
    /// the ethics and government (random parts drawn, see random_ethics / random_authority), a
    /// planet scope's planet owned and its colony the capital for a type that needs a colony,
    /// SetGovernmentAndCivics' two draws for a type with a government, `flag = random` (one draw;
    /// the flag left as the type's [I]), the ruler (a created leader), the policies
    /// (InitializePolicy), then the caller runs `effect` and on_country_created (a scope draw
    /// each)
    fn create(&self, c: &C, t: &Table) -> R<Option<f64>> {
        let ob = &self.ob;
        let ctype = tv(c, t, "ctype")?;
        let tb = match ctype.text() {
            Some(k) => c.def_block("common/country_types", k)?,
            None => V::Nil,
        };
        if !tb.truthy() {
            return Ok(None);
        }
        let co = c.new_block()?;
        c.append(&co, "initialized", &V::s("yes"))?;
        let flag = c.new_block()?;
        let tflag: Value = t.get("flag")?;
        if let Value::Table(fl) = &tflag {
            for e in fl.sequence_values::<Value>() {
                let e = e?;
                if let Value::Table(et) = &e {
                    if truthy(&et.get::<Value>("op")?) && truthy(&et.get::<Value>("key")?) {
                        c.wcall("append_entry", (c.lv(&flag)?, e.clone()))?;
                    }
                }
            }
        } else {
            let colors: Vec<Rc<str>> = ["red", "black", "null", "null"].iter().map(|x| Rc::from(*x)).collect();
            c.append(&flag, "colors", &quoted_list(c, &colors)?)?;
        }
        c.append(&co, "flag", &flag)?;
        let sid = tv(c, t, "species")?;
        let sname = if sid.truthy() { c.path(&c.obj_of("species_db", idn(&sid))?, &["name", "key"])? } else { V::Nil };
        let tname = tv(c, t, "name")?;
        if tname.truthy() && !tname.eq_str("random") {
            c.append(&co, "custom_name", &V::s("yes"))?;
            c.append(&co, "name", &key_block(c, &tname, None)?)?;
            c.append(&co, "adjective", &key_block(c, &or(tv(c, t, "adjective")?, tname.clone()), None)?)?;
        } else {
            let n = if sname.truthy() { sname.unq() } else { V::s("SPEC_Unknown") };
            c.append(&co, "name", &adjective(c, &n)?)?;
            c.append(&co, "adjective", &adjective(c, &n)?)?;
        }
        c.append(&co, "tech_status", &self.techs_block(c)?)?;
        let gc = tv(c, t, "graphical_culture")?;
        if gc.truthy() {
            c.append_q(&co, "graphical_culture", &gc, true)?;
        }
        if sid.truthy() {
            c.append(&co, "founder_species_ref", &sid)?;
        }
        let ethos: Value = t.get("ethos")?;
        let ethics: Vec<V> = if c.v(ethos.clone()).eq_str("random") {
            self.random_ethics(c)?.into_iter().map(V::Str).collect()
        } else {
            self.strings(c, &ethos)?
        };
        let eth = c.new_block()?;
        c.append(&eth, "ethics", &quoted_values(c, &ethics)?)?;
        c.append(&co, "ethos", &eth)?;
        let gov = c.new_block()?;
        let auth = tv(c, t, "authority")?;
        let auth = if auth.eq_str("random") { V::Str(self.random_authority(c)?) } else { auth };
        if auth.truthy() {
            c.append_q(&gov, "authority", &auth, true)?;
        }
        let civics: Vec<V> = self.strings(c, &t.get("civics")?)?.into_iter().filter(|x| !x.eq_str("random")).collect();
        c.append(&gov, "civics", &quoted_values(c, &civics)?)?;
        let origin = tv(c, t, "origin")?;
        if origin.truthy() {
            c.append_q(&gov, "origin", &origin, true)?;
        }
        c.append(&co, "government", &gov)?;
        let mut list = tv(c, t, "name_list")?;
        if !list.truthy() && sid.truthy() {
            list = c.field(&c.obj_of("species_db", idn(&sid))?, "name_list")?.unq();
        }
        if list.truthy() {
            c.append_q(&co, "name_list", &list, true)?;
        }
        for k in ["active_policies", "owned_leaders", "owned_planets", "controlled_colonies", "controlled_planets"] {
            c.append(&co, k, &c.new_block()?)?;
        }
        c.append_q(&co, "type", &ctype, true)?;
        let modules = c.new_block()?;
        for k in ["standard_event_module", "exclusive_diplomacy_module", "basic_technology_module"] {
            c.append(&modules, k, &c.new_block()?)?;
        }
        c.append(&co, "modules", &modules)?;
        let fm = c.new_block()?;
        c.append(&fm, "owned_fleets", &c.new_block()?)?;
        c.append(&co, "fleets_manager", &fm)?;
        c.append(&co, "customization", &V::s("default"))?;
        c.append(&co, "starbase_capacity_used", &V::Num(0.0))?;
        c.append(&co, "starbase_capacity", &V::Num(3.0))?;
        if sid.truthy() {
            let tostring: Function = c.lua.globals().get("tostring")?;
            let text: String = tostring.call(c.lv(&sid)?)?;
            c.append(&co, "owned_species_refs", &c.text_list(&[text])?)?;
        }
        let id = ob.create(c, "country", &co)?;
        ob.set_meta(c, "last_created_country", Value::Number(id))?;
        // a planet scope and a type that needs a colony: the planet owned, controlled, its colony
        // the capital (CPlanet::SetOwner, SetController, colonize_date, CCountry::SetCapital) [V]
        let planet = tv(c, t, "planet")?;
        if planet.truthy() && needs_colony(c, &tb)? {
            if let Some(pid) = idn(&planet) {
                self.set_planet_owner(c, pid, id)?;
                self.set_planet_controller(c, pid, id)?;
                if let Some(cid) = self.planet_colony(c, pid)? {
                    self.set_capital(c, id, cid)?;
                }
            }
        }
        if !c.dfield(&tb, "government")?.eq_str("no") {
            ob.draw(c)?;
            ob.draw(c)?;
        }
        if c.v(tflag).eq_str("random") {
            ob.draw(c)?;
        }
        // the ruler (CCountry::RandomizeRuler when the country has none) [I: through
        // leaders.create]
        if ob.has_domain("leaders")? && sid.truthy() {
            let a = c.lua.create_table()?;
            a.set("country", id)?;
            a.set("class", "official")?;
            a.set("species", c.lv(&sid)?)?;
            let create = ob.domain_fn("leaders", "create")?.ok_or_else(|| mlua::Error::RuntimeError("attempt to call field 'create' (a nil value)".into()))?;
            let lid: Value = create.call(a)?;
            if truthy(&lid) {
                c.set(&c.obj("country", id)?, "ruler", &c.v(lid))?;
            }
        }
        if ob.has_domain("leaders")? {
            let f = ob.domain_fn("leaders", "initialize_policies")?.ok_or_else(|| mlua::Error::RuntimeError("attempt to call field 'initialize_policies' (a nil value)".into()))?;
            f.call::<()>(id)?;
        }
        // default_ships (yes unless the effect says no): CCountry::SetDefaultShipDesigns,
        // engine.ai.designer of branch ai-fleets when it is there (no stations)
        if !matches!(t.get::<Value>("default_ships")?, Value::Boolean(false)) {
            let require: Function = c.lua.globals().get("require")?;
            if let Ok(Value::Table(designer)) = require.call::<Value>("engine.ai.designer") {
                if let Value::Function(f) = designer.get::<Value>("set_default_designs")? {
                    let _ = f.call::<()>((id, false));
                }
            }
        }
        Ok(Some(id))
    }
}

/// a list of quoted tokens of string values (`{ text = x, quoted = true }`)
fn quoted_values(c: &C, items: &[V]) -> R<V> {
    let t = c.lua.create_table_with_capacity(items.len(), 0)?;
    for (i, s) in items.iter().enumerate() {
        let x = c.lua.create_table_with_capacity(0, 2)?;
        x.raw_set("text", c.lv(s)?)?;
        x.raw_set("quoted", true)?;
        t.raw_set(i + 1, x)?;
    }
    Ok(V::T(t))
}

fn needs_colony(c: &C, tb: &V) -> R<bool> {
    let f = if tb.truthy() { c.dfield(tb, "faction")? } else { V::Nil };
    Ok(!(f.is_block() && c.dfield(&f, "needs_colony")?.eq_str("no")))
}

fn num_arg(a: &MultiValue, i: usize, what: &str) -> R<f64> {
    match arg(a, i) {
        Value::Number(n) => Ok(n),
        Value::Integer(n) => Ok(n as f64),
        v => Err(mlua::Error::RuntimeError(format!("objects_countries.{what}: a number expected, got {}", v.type_name()))),
    }
}

/// The Lua module (`engine.script.objects_countries`): its functions and appliers.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let cn = Rc::new(Cn { ob: ob.clone(), start_techs: RefCell::new(None) });
    let m = lua.create_table()?;
    ob.m.set("countries", m.clone())?;

    macro_rules! f {
        ($name:literal, |$s:ident, $c:ident, $a:ident| $body:expr) => {{
            let $s = cn.clone();
            m.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $s.ob.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    f!("create_species", |s, c, a| {
        let Value::Table(t) = arg(&a, 0) else { return Err(mlua::Error::RuntimeError("create_species: a table expected".into())) };
        Ok(opt(s.create_species(&c, &t)?))
    });
    f!("create_colony_object", |s, c, a| Ok(MultiValue::from_vec(vec![Value::Number(s.create_colony_object(&c, num_arg(&a, 0, "create_colony_object")?)?)])));
    f!("set_planet_owner", |s, c, a| Ok(MultiValue::from_vec(vec![Value::Boolean(s.set_planet_owner(&c, num_arg(&a, 0, "set_planet_owner")?, num_arg(&a, 1, "set_planet_owner")?)?)])));
    f!("set_planet_controller", |s, c, a| Ok(MultiValue::from_vec(vec![Value::Boolean(s.set_planet_controller(
        &c,
        num_arg(&a, 0, "set_planet_controller")?,
        num_arg(&a, 1, "set_planet_controller")?
    )?)])));
    f!("set_capital", |s, c, a| Ok(MultiValue::from_vec(vec![Value::Boolean(s.set_capital(&c, num_arg(&a, 0, "set_capital")?, num_arg(&a, 1, "set_capital")?)?)])));
    f!("create", |s, c, a| {
        let Value::Table(t) = arg(&a, 0) else { return Err(mlua::Error::RuntimeError("create: a table expected".into())) };
        Ok(opt(s.create(&c, &t)?))
    });

    {
        let s = cn.clone();
        ob.register(lua, "create_species", move |ob, c, t| match s.create_species(c, &t)? {
            Some(sid) => ob.applied("create_species", Value::Number(sid)),
            None => ob.skipped("create_species", "not made"),
        })?;
    }
    // set_owner on a planet (CSetOwnerEffect 0x36e0a80): only a planet with pops, or of a class
    // that allows it, or for a country type that can own empty planets (can_own_empty_planets) [V]
    {
        let s = cn.clone();
        ob.register(lua, "set_planet_owner", move |ob, c, t| {
            let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
            let p = c.obj_of("planet", pid)?;
            let country = tv(c, &t, "country")?;
            let co = c.obj_of("country", idn(&country))?;
            if !p.truthy() || !co.truthy() {
                return ob.skipped("set_owner", "no planet or country");
            }
            let pid = pid.unwrap_or(NO_ID);
            let country = idn(&country).unwrap_or(NO_ID);
            let cid = s.planet_colony(c, pid)?;
            let pops = match cid {
                Some(cid) => !c.list(&c.field(&c.obj("colony", cid)?, "pop_groups")?)?.is_empty(),
                None => false,
            };
            let ct = c.field(&co, "type")?.unq();
            let ctk = ct.text().unwrap_or("").to_string();
            let empty_ok = c.def("common/country_types", &ctk)?.is_some() && c.def_field("common/country_types", &ctk, "can_own_empty_planets")?.eq_str("yes");
            if !pops && !empty_ok && rf(&c.field(&p, "owner")?) != Some(country) {
                return ob.skipped("set_owner", "empty planet");
            }
            s.set_planet_owner(c, pid, country)?;
            ob.applied("set_owner", Value::Nil)
        })?;
    }
    {
        let s = cn.clone();
        ob.register(lua, "set_planet_controller", move |ob, c, t| {
            let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
            let country = tv(c, &t, "country")?;
            let Some(pid) = pid else {
                return ob.skipped("set_controller", "no planet or country");
            };
            if !c.obj_of("country", idn(&country))?.truthy() {
                return ob.skipped("set_controller", "no planet or country");
            }
            s.set_planet_controller(c, pid, idn(&country).unwrap_or(NO_ID))?;
            ob.applied("set_controller", Value::Nil)
        })?;
    }
    // set_capital = yes (CSetCapitalEffect 0x37101f0): the scope's colony the capital of its
    // owner [V]
    {
        let s = cn.clone();
        ob.register(lua, "set_capital", move |ob, c, t| {
            let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
            let cid = match pid {
                Some(p) => s.planet_colony(c, p)?,
                None => None,
            };
            let owner = match pid {
                Some(p) => rf(&c.field(&c.obj("planet", p)?, "owner")?),
                None => None,
            };
            let (Some(cid), Some(owner)) = (cid, owner) else {
                return ob.skipped("set_capital", "no colony or owner");
            };
            s.set_capital(c, owner, cid)?;
            ob.applied("set_capital", Value::Nil)
        })?;
    }
    // create_colony = { owner species ethos } (CCreateOrStartColonyEffect<SCreateColony>
    // 0x370e540): the planet owned and controlled, its colonization data (the species:
    // colonizing, not ported) [V]
    {
        let s = cn.clone();
        ob.register(lua, "create_colony", move |ob, c, t| {
            let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
            let owner = tv(c, &t, "owner")?;
            let Some(pid) = pid else {
                return ob.skipped("create_colony", "no planet or owner");
            };
            if !c.obj_of("country", idn(&owner))?.truthy() {
                return ob.skipped("create_colony", "no planet or owner");
            }
            let owner = idn(&owner).unwrap_or(NO_ID);
            s.set_planet_owner(c, pid, owner)?;
            s.set_planet_controller(c, pid, owner)?;
            ob.applied("create_colony", Value::Nil)
        })?;
    }
    {
        let s = cn.clone();
        ob.register(lua, "create_country", move |ob, c, t| match s.create(c, &t)? {
            Some(id) => ob.applied("create_country", Value::Number(id)),
            None => ob.skipped("create_country", "not made"),
        })?;
    }
    Ok(m)
}

fn opt(v: Option<f64>) -> MultiValue {
    MultiValue::from_vec(vec![v.map_or(Value::Nil, Value::Number)])
}

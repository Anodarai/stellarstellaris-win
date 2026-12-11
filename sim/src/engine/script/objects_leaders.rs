//! `engine.script.objects_leaders` in Rust: leaders and policies made by script (create_leader,
//! set_leader / assign_leader, set_policy, add_council_agenda_progress) and a new country's
//! starting policies, from the 4.5.2 Linux build (docs/script_objects.md "Leaders", "Policies"),
//! and the council (`leaders.council`).
//!
//! A leader in the save's form (the 2200.01.11 save's leaders):
//!   { name = { full_names = { key = "%LEADER_2%" variables = { { key = "1" value = { key } } ... } }
//!     use_full_regnal_name = yes } species portrait gender country creator class tier location
//!     date recruitment_date age job ethic background_planet = { type = planet reference } traits
//!     level bonus_skill_level }

use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, Lw, C, R, V};
use super::objects::{eval_of, idn, lua_err_text, names, pick, rf, scope, text_is, truthy, tv, Ob, NO_ID};
use super::scope_random::lua_mod;

struct Ld {
    ob: Rc<Ob>,
}

/// `eval.S(kind, v)` of a raw value
fn scope_v(eval: &Table, kind: &str, id: Value) -> R<Value> {
    eval.get::<Function>("S")?.call((kind, id))
}

fn key_block(c: &C, key: &V) -> R<V> {
    let b = c.new_block()?;
    c.append_q(&b, "key", key, true)?;
    Ok(b)
}

/// `pcall(eval.trigger, tb, eval.new_ctx(eval.S(kind, id)))` -> ok and r
fn trigger(eval: &Table, tb: &Value, kind: &str, id: Value) -> R<bool> {
    let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope_v(eval, kind, id)?)?;
    let f: Function = eval.get("trigger")?;
    Ok(match f.call::<Value>((tb.clone(), ctx)) {
        Ok(r) => truthy(&r),
        Err(_) => false,
    })
}

/// The index (1-based) of the first entry of `o` keyed `key` (`world.entry(o, key)`)
fn entry_pos(c: &C, o: &V, key: &str) -> R<Option<usize>> {
    Ok(c.entries(o)?.into_iter().find(|e| e.key_is(key)).map(|e| e.pos))
}

/// `#l + 1`, or after the last entry keyed one of `keys`
fn after_keys(c: &C, l: &V, keys: &[&str]) -> R<usize> {
    let es = c.entries(l)?;
    let mut pos = es.len() + 1;
    for e in &es {
        if keys.iter().any(|k| e.key_is(k)) {
            pos = e.pos + 1;
        }
    }
    Ok(pos)
}

impl Ld {
    fn ob(&self) -> &Ob {
        &self.ob
    }

    fn today_text(&self, c: &C) -> R<String> {
        let d = match eval_of(c)? {
            Some(eval) => match eval.get::<Value>("today")? {
                Value::Function(f) => match f.call::<Value>(())? {
                    Value::Number(n) => n,
                    Value::Integer(i) => i as f64,
                    v if truthy(&v) => c.v(v).num().unwrap_or(0.0),
                    _ => 0.0,
                },
                _ => 0.0,
            },
            None => 0.0,
        };
        let y = (d / 360.0).floor();
        let m = (lua_mod(d, 360.0) / 30.0).floor() + 1.0;
        let dd = lua_mod(d, 30.0) + 1.0;
        Ok(format!("{}.{:02}.{:02}", y as i64, m as i64, dd as i64))
    }

    /// GetFixedPointForMacro: one draw, draw % 100000 (a CFixedPoint in [0, 1))
    fn draw_fp(&self, c: &C) -> R<f64> {
        Ok(lua_mod(self.ob().draw(c)?, 100000.0))
    }

    /// GetWeightedRandom over integer weights (0x4274730): r = draw % total, the first weight
    /// whose running sum is above r (0-based)
    fn weighted(&self, c: &C, weights: &[f64]) -> R<Option<usize>> {
        let total: f64 = weights.iter().filter(|w| **w > 0.0).sum();
        if total <= 0.0 {
            return Ok(None);
        }
        let r = lua_mod(self.ob().draw(c)?, total);
        let mut cum = 0.0;
        for (i, w) in weights.iter().enumerate() {
            if *w > 0.0 {
                cum += w;
                if cum > r {
                    return Ok(Some(i));
                }
            }
        }
        Ok(None)
    }

    // --- names (CNameListManager::TakeRandomCharacterName 0x1dc1140,
    // CNameListCharacter::GetRandomName 0x1dbba90, CNameListCulture::GetRandomName 0x1dbaae0) [V]

    /// the three gender lists of a kind of a name set: { male, female, neutral }
    fn gender_lists(&self, c: &C, set: &V, kind: &str) -> R<[Vec<Rc<str>>; 3]> {
        Ok([names(c, set, &format!("{kind}_male"))?, names(c, set, &format!("{kind}_female"))?, names(c, set, kind)?])
    }

    fn has_names(l: &[Vec<Rc<str>>; 3], g: u8) -> bool {
        if !l[2].is_empty() {
            return true;
        }
        match g {
            0 => !l[0].is_empty(),
            1 => !l[1].is_empty(),
            _ => !l[0].is_empty() || !l[1].is_empty(),
        }
    }

    /// one name of a kind's lists for a gender: indeterminable picks a list (a draw over the
    /// non-empty ones, weight 100000 each); else the gender's, or the neutral one; then
    /// draw % count
    fn pick_name(&self, c: &C, l: &[Vec<Rc<str>>; 3], g: u8) -> R<Option<Rc<str>>> {
        let idx = if g == 2 {
            let w = |x: &Vec<Rc<str>>| if x.is_empty() { 0.0 } else { 100000.0 };
            self.weighted(c, &[w(&l[0]), w(&l[1]), w(&l[2])])?
        } else if !l[g as usize].is_empty() {
            Some(g as usize)
        } else if !l[2].is_empty() {
            Some(2)
        } else {
            None
        };
        let Some(list) = idx.map(|i| &l[i]) else {
            return Ok(None);
        };
        if list.is_empty() {
            return Ok(None);
        }
        Ok(Some(list[pick(self.ob().draw(c)?, list.len())].clone()))
    }

    /// a name: the set by weight (one fixed-point draw), full or first + second (a coin when all
    /// three kinds exist), the names drawn -> the save's name block
    fn random_name(&self, c: &C, list_key: &V, g: u8) -> R<V> {
        let key = list_key.text().unwrap_or("").to_string();
        let nl = c.def_block("common/name_lists", &key)?;
        let cn = if nl.truthy() { c.dfield(&nl, "character_names")? } else { V::Nil };
        if !cn.is_block() {
            return Ok(V::Nil);
        }
        let mut sets: Vec<(V, f64)> = Vec::new();
        let mut total = 0.0;
        for e in c.entries(&cn)? {
            if e.key.is_some() && e.is_block() {
                let w = c.dfield(&e.value, "weight")?.num().unwrap_or(1.0);
                total += w;
                sets.push((e.value, w));
            }
        }
        if sets.is_empty() {
            return Ok(V::Nil);
        }
        let fp = self.draw_fp(c)?;
        let mut set = sets[sets.len() - 1].0.clone();
        let mut cum = 0.0;
        for s in &sets {
            cum += s.1;
            if fp * total < cum * 100000.0 {
                set = s.0.clone();
                break;
            }
        }
        let full = self.gender_lists(c, &set, "full_names")?;
        let first = self.gender_lists(c, &set, "first_names")?;
        let second = self.gender_lists(c, &set, "second_names")?;
        let (hf, h1, h2) = (Self::has_names(&full, g), Self::has_names(&first, g), Self::has_names(&second, g));
        let use_full = if hf && h1 && h2 { lua_mod(self.ob().draw(c)?, 2.0) == 0.0 } else { hf };
        let name = c.new_block()?;
        let txt = |x: Option<Rc<str>>| V::Str(x.unwrap_or_else(|| Rc::from("")));
        let fname = if use_full {
            let k = self.pick_name(c, &full, g)?;
            key_block(c, &txt(k))?
        } else {
            let a = self.pick_name(c, &first, g)?;
            let b = self.pick_name(c, &second, g)?;
            let f = c.new_block()?;
            c.append_q(&f, "key", &V::s("%LEADER_2%"), true)?;
            let v1 = c.new_block()?;
            let v2 = c.new_block()?;
            c.append_q(&v1, "key", &V::s("1"), true)?;
            c.append(&v1, "value", &key_block(c, &txt(a))?)?;
            c.append_q(&v2, "key", &V::s("2"), true)?;
            c.append(&v2, "value", &key_block(c, &txt(b))?)?;
            let vars = c.lua.create_table()?;
            vars.raw_set(1, c.lv(&v1)?)?;
            vars.raw_set(2, c.lv(&v2)?)?;
            c.append(&f, "variables", &V::T(vars))?;
            f
        };
        c.append(&name, "full_names", &fname)?;
        c.append(&name, "use_full_regnal_name", &V::s("yes"))?;
        Ok(name)
    }

    // --- leaders ------------------------------------------------------------------------------

    fn species_field(&self, c: &C, sid: &V, key: &str) -> R<V> {
        if !sid.truthy() {
            return Ok(V::Nil);
        }
        let s = c.obj_of("species_db", idn(sid))?;
        if s.truthy() {
            c.field(&s, key)
        } else {
            Ok(V::Nil)
        }
    }

    fn append_owned(&self, c: &C, country: f64, lid: f64) -> R<()> {
        let co = c.obj("country", country)?;
        if !co.truthy() {
            return Ok(());
        }
        let l = self.ob().list_of(c, &co, "owned_leaders")?;
        c.append_value(&l, &V::Num(lid))?;
        let idx: Table = c.w.get("leaders_of")?;
        let l = match idx.get::<Value>(country)? {
            Value::Table(l) => l,
            _ => {
                let l = c.lua.create_table()?;
                idx.set(country, l.clone())?;
                l
            }
        };
        l.raw_set(l.raw_len() + 1, lid)
    }

    /// `leaders.create(t)` -> leader id: anon::CreateLeader (0x36d32a0), its draws in the game's
    /// order: the class (a draw when not given), the ethic (a draw over the country's ethics:
    /// RandomizeBackground needs the jobs, not ported [I]), the gender (a draw when the species
    /// has both), the name (twice: Initialize and SetupLeaderFromData), the first level-up (two
    /// draws, on_leader_level_up), the age (two fixed-point draws, triangular between
    /// LEADER_AGE_MIN and MAX), the owned leader, then OnSpawned (two draws, on_leader_spawned)
    fn create(&self, c: &C, t: &Table) -> R<Option<f64>> {
        let ob = self.ob();
        let country_v = tv(c, t, "country")?;
        let co = c.obj_of("country", idn(&country_v))?;
        if !co.truthy() {
            return Ok(None);
        }
        let country = idn(&country_v).unwrap_or(NO_ID);
        let mut class = tv(c, t, "class")?;
        let known = match class.text() {
            Some(k) => c.def("common/leader_classes", k)?.is_some(),
            None => false,
        };
        if !known {
            let cl = ob.ordered_list(c, "common/leader_classes")?;
            if cl.is_empty() {
                return Ok(None);
            }
            class = V::Str(cl[pick(ob.draw(c)?, cl.len())].0.clone());
        }
        let sp = tv(c, t, "species")?;
        let sid = if sp.truthy() { sp } else { rf(&c.field(&co, "founder_species_ref")?).map_or(V::Nil, V::Num) };
        // Initialize: the ethic (no background: the country's ethics, its regular variant)
        let mut ethic = V::Nil;
        let skip_background = tv(c, t, "skip_background")?.truthy();
        if !skip_background {
            let eth: Vec<String> = c
                .list(&c.path(&co, &["ethos", "ethics"])?)?
                .iter()
                .map(|x| super::lw::unq(x).to_string())
                .collect();
            if !eth.is_empty() {
                let e = &eth[pick(ob.draw(c)?, eth.len())];
                ethic = V::s(&match e.strip_prefix("ethic_fanatic_") {
                    Some(rest) => format!("ethic_{rest}"),
                    None => e.clone(),
                });
            }
        }
        let gender = tv(c, t, "gender")?;
        let sg = self.species_field(c, &sid, "gender")?.unq();
        let g = if gender.eq_str("male") {
            Some(0)
        } else if gender.eq_str("female") {
            Some(1)
        } else if gender.eq_str("indeterminable") {
            Some(2)
        } else {
            None
        };
        let gdraw = if sg.eq_str("indeterminable") { 2 } else { lua_mod(ob.draw(c)?, 2.0) as u8 };
        let g = g.unwrap_or(gdraw);
        let mut list = self.species_field(c, &sid, "name_list")?.unq();
        if !list.truthy() {
            list = c.field(&co, "name_list")?.unq();
        }
        let mut name = tv(c, t, "name")?;
        if !name.truthy() {
            self.random_name(c, &list, g)?;
            name = self.random_name(c, &list, g)?;
        }
        let b = c.new_block()?;
        c.append(&b, "name", &if name.truthy() { name } else { key_block(c, &V::s(""))? })?;
        if sid.truthy() {
            c.append(&b, "species", &sid)?;
        }
        let portrait = self.species_field(c, &sid, "portrait")?;
        if portrait.truthy() {
            c.append_q(&b, "portrait", &portrait.unq(), true)?;
        }
        if g == 0 {
            c.append(&b, "gender", &V::s("male"))?;
        } else if g == 1 {
            c.append(&b, "gender", &V::s("female"))?;
        }
        c.append(&b, "country", &country_v)?;
        c.append(&b, "creator", &country_v)?;
        c.append_q(&b, "class", &class, true)?;
        c.append_q(&b, "tier", &V::s("leader_tier_default"), true)?;
        let date = V::s(&self.today_text(c)?);
        c.append_q(&b, "date", &date, true)?;
        c.append_q(&b, "recruitment_date", &date, true)?;
        // the age: (fp1 + fp2) / 2 of the range, truncated, over LEADER_AGE_MIN..MAX (25..45) [V]
        let (lo, hi) = (25.0, 45.0);
        let r = (self.draw_fp(c)? + self.draw_fp(c)?) / 2.0;
        let age = tv(c, t, "age")?;
        let age = if age.truthy() { age } else { V::Num(((hi - lo) * r / 100000.0).floor() + lo) };
        c.append(&b, "age", &age)?;
        if ethic.truthy() {
            c.append_q(&b, "ethic", &ethic, true)?;
        }
        let cap = rf(&c.field(&co, "capital")?);
        let bp = match cap {
            Some(cap) => c.index("colony_planet", cap)?,
            None => V::Nil,
        };
        if bp.truthy() && !skip_background {
            let bpb = c.new_block()?;
            c.append(&bpb, "type", &V::s("planet"))?;
            c.append(&bpb, "reference", &bp)?;
            c.append(&b, "background_planet", &bpb)?;
        }
        let skill = tv(c, t, "skill")?;
        let level = if skill.truthy() { super::objects::need_num(&skill, "skill")?.max(1.0) } else { 1.0 };
        if let Value::Table(traits) = t.get::<Value>("traits")? {
            for x in traits.sequence_values::<Value>() {
                let Value::Table(x) = x? else { continue };
                let n = c.v(x.raw_get::<Value>(1)?).num().unwrap_or(0.0);
                let key = c.v(x.raw_get::<Value>(2)?);
                if n <= level {
                    if let Some(k) = key.text() {
                        if !k.starts_with("random") && c.def("common/traits", k)?.is_some() {
                            c.append_q(&b, "traits", &key, true)?;
                        }
                    }
                }
            }
        }
        c.append(&b, "level", &V::Num(level))?;
        c.append(&b, "bonus_skill_level", &V::Num(0.0))?;
        if tv(c, t, "hidden")?.truthy() {
            c.append(&b, "leader_flags", &V::Num(512.0))?;
        }
        let lid = ob.create(c, "leaders", &b)?;
        self.append_owned(c, country, lid)?;
        // the first level-up's two draws and on_leader_level_up (this = the leader, from = the
        // country)
        let eval = eval_of(c)?;
        ob.draw(c)?;
        ob.draw(c)?;
        if let Some(eval) = &eval {
            ob.on_action(c, "on_leader_level_up", scope(eval, "leader", lid)?, scope_v(eval, "country", c.lv(&country_v)?)?)?;
        }
        // OnSpawned: two draws, on_leader_spawned (this = the country, from = the leader)
        ob.draw(c)?;
        ob.draw(c)?;
        if let Some(eval) = &eval {
            ob.on_action(c, "on_leader_spawned", scope_v(eval, "country", c.lv(&country_v)?)?, scope(eval, "leader", lid)?)?;
        }
        Ok(Some(lid))
    }

    /// the leader's location (CLeader::SetLocation): `location = { type assignment id position }`
    fn set_location(&self, c: &C, l: &V, ltype: &str, id: &V) -> R<()> {
        let loc = c.new_block()?;
        c.append(&loc, "type", &V::s(ltype))?;
        c.append(&loc, "assignment", &V::s("none"))?;
        c.append(&loc, "id", id)?;
        c.append(&loc, "position", &V::Num(0.0))?;
        match entry_pos(c, l, "location")? {
            Some(pos) => {
                c.set_entry(l, pos, &loc)?;
            }
            None => {
                let pos = after_keys(c, l, &["tier"])?;
                c.insert(l, pos, "location", &loc)?;
            }
        }
        Ok(())
    }

    // --- policies -----------------------------------------------------------------------------

    fn policy_entry(&self, c: &C, co: &V, group: &V) -> R<Option<V>> {
        let ap = c.field(co, "active_policies")?;
        if !ap.is_block() {
            return Ok(None);
        }
        for e in c.entries(&ap)? {
            if e.bare_block() && c.field(&e.value, "policy")?.unq().lua_eq(group) {
                return Ok(Some(e.value));
            }
        }
        Ok(None)
    }

    fn run_option_effect(&self, c: &C, group: &V, option: &V, key: &str, country: Value) -> R<()> {
        let Some(g) = group.text() else { return Ok(()) };
        let pd = c.def_block("common/policies", g)?;
        if !c.def("common/policies", g)?.is_some() {
            return Ok(());
        }
        let mut opt = V::Nil;
        for e in c.entries(&pd)? {
            if e.key_is("option") && e.is_block() && c.dfield(&e.value, "name")?.unq().lua_eq(option) {
                opt = e.value;
            }
        }
        let eff = if opt.truthy() { c.dfield(&opt, key)? } else { V::Nil };
        if eff.is_block() && c.len(&eff)? > 0 {
            let seed = self.ob().draw(c)?;
            if let Some(eval) = eval_of(c)? {
                let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope_v(&eval, "country", country)?)?;
                eval.get::<Function>("seed_scope")?.call::<()>((ctx.clone(), seed))?;
                let _ = eval.get::<Function>("effect")?.call::<Value>((c.lv(&eff)?, ctx));
            }
        }
        Ok(())
    }

    fn push_policy(&self, c: &C, co: &V, group: &V, option: &V) -> R<V> {
        let mut ap = c.field(co, "active_policies")?;
        if !ap.is_block() {
            ap = c.child(co, "active_policies")?;
        }
        let b = c.new_block()?;
        c.append_q(&b, "policy", group, true)?;
        c.append_q(&b, "selected", option, true)?;
        c.push(&ap, &b)?;
        Ok(b)
    }

    /// `leaders.initialize_policies(country)`: CCountry::UpdatePolicies -> InitializePolicy
    /// (0x23999f0) for each policy group the country has no entry of: the potential and valid
    /// option with the highest ai_weight (the first of equals), no draw; its on_enabled (a draw
    /// when non-empty). The groups' and options' potential / valid triggers and the weights'
    /// modifiers are evaluated in the country's scope; a group whose potential fails is left out
    /// [V for the rule; group order: database order I]
    fn initialize_policies(&self, c: &C, country: Value) -> R<f64> {
        let co = c.obj_of("country", idn(&c.v(country.clone())))?;
        if !co.truthy() {
            return Ok(0.0);
        }
        let eval = eval_of(c)?;
        let holds = |block: &V, key: &str| -> R<bool> {
            let tb = if block.truthy() { c.dfield(block, key)? } else { V::Nil };
            let Some(eval) = &eval else { return Ok(true) };
            if !tb.is_block() {
                return Ok(true);
            }
            trigger(eval, &c.lv(&tb)?, "country", country.clone())
        };
        let mut n = 0.0;
        for (group, d) in self.ob().ordered_list(c, "common/policies")? {
            let gv = V::Str(group.clone());
            let gb = c.get(&d, "block")?;
            if self.policy_entry(c, &co, &gv)?.is_none() && holds(&gb, "potential")? {
                let mut best = V::Nil;
                let mut bw = 0.0;
                for e in c.entries(&gb)? {
                    if e.key_is("option") && e.is_block() {
                        let opt = e.value;
                        if holds(&opt, "potential")? && holds(&opt, "valid")? {
                            let aw = c.dfield(&opt, "ai_weight")?;
                            let mut w = 1.0;
                            if let (true, Some(eval)) = (aw.is_block(), &eval) {
                                let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope_v(eval, "country", country.clone())?)?;
                                let base = c.dfield(&aw, "base")?;
                                let base = if base.truthy() { base } else { c.dfield(&aw, "weight")? };
                                let base = base.num().unwrap_or(1.0);
                                if let Ok(v) = eval.get::<Function>("weight")?.call::<Value>((c.lv(&aw)?, ctx, base)) {
                                    if truthy(&v) {
                                        if let Some(x) = c.v(v).num() {
                                            w = x;
                                        }
                                    }
                                }
                            }
                            if w > -1.0 && (!best.truthy() || w > bw) {
                                best = c.dfield(&opt, "name")?.unq();
                                bw = w;
                            }
                        }
                    }
                }
                if best.truthy() {
                    self.push_policy(c, &co, &gv, &best)?;
                    self.run_option_effect(c, &gv, &best, "on_enabled", country.clone())?;
                    n += 1.0;
                }
            }
        }
        Ok(n)
    }

    // --- the council (CGovernment's council positions; CCouncilPosition in the save's
    // `council_positions = { council_positions = { <id> = { country type leader } } }`, the
    // government's `council_positions = { <ids> }` and `picked_council_types = { <types> }`,
    // `unlocked_civic_council_slots` (+0x88, CGovernment::WriteMembers 0x1c10570) [V])

    /// the positions' store, made as the save has it (inside its `council_positions` wrapper)
    /// when a generated game has none yet
    fn position_store(&self, c: &C) -> R<bool> {
        let sb: Table = c.w.get("store_blocks")?;
        if truthy(&sb.get::<Value>("council_positions")?) {
            return Ok(true);
        }
        let tree = c.wget("tree")?;
        if !tree.truthy() {
            return Ok(false);
        }
        let lua = &c.lua;
        let inner = lua.create_table()?;
        let kt = |text: &str| -> R<Table> {
            let k = lua.create_table()?;
            k.set("text", text)?;
            Ok(k)
        };
        let e1 = lua.create_table()?;
        e1.set("key", kt("council_positions")?)?;
        e1.set("op", "=")?;
        e1.set("value", inner.clone())?;
        let v = lua.create_table()?;
        v.raw_set(1, e1)?;
        let e0 = lua.create_table()?;
        e0.set("key", kt("council_positions")?)?;
        e0.set("op", "=")?;
        e0.set("value", v)?;
        c.push_raw(&tree, Value::Table(e0))?;
        for k in ["stores", "ids", "entries"] {
            let t: Table = c.w.get(k)?;
            t.set("council_positions", lua.create_table()?)?;
        }
        sb.set("council_positions", inner)?;
        Ok(true)
    }

    fn government(&self, c: &C, co: &V) -> R<V> {
        let g = if co.truthy() { c.field(co, "government")? } else { V::Nil };
        Ok(if g.is_block() { g } else { V::Nil })
    }

    fn list_block(&self, c: &C, g: &V, key: &str) -> R<V> {
        let b = c.field(g, key)?;
        if b.is_block() {
            Ok(b)
        } else {
            c.child(g, key)
        }
    }

    fn positions(&self, c: &C, country: Option<f64>) -> R<Vec<f64>> {
        let co = c.obj_of("country", country)?;
        let g = self.government(c, &co)?;
        let l = if g.truthy() { c.field(&g, "council_positions")? } else { V::Nil };
        Ok(c.list_nums(&l)?.into_iter().flatten().collect())
    }

    /// CGameState::CreateCouncilPosition (0x1b489b0) and the government's two arrays
    fn add_position(&self, c: &C, country: f64, ctype: &V) -> R<Option<f64>> {
        let co = c.obj("country", country)?;
        let g = self.government(c, &co)?;
        if !g.truthy() || !self.position_store(c)? {
            return Ok(None);
        }
        let b = c.new_block()?;
        c.append(&b, "country", &V::Num(country))?;
        c.append_q(&b, "type", ctype, true)?;
        let id = self.ob().create(c, "council_positions", &b)?;
        let l = self.list_block(c, &g, "council_positions")?;
        c.append_value(&l, &V::Num(id))?;
        let l = self.list_block(c, &g, "picked_council_types")?;
        c.wcall("append_value", (c.lv(&l)?, c.lv(ctype)?, true))?;
        Ok(Some(id))
    }

    fn holds(&self, c: &C, country: f64, block: &V, key: &str, default: bool) -> R<bool> {
        let tb = if block.truthy() { c.dfield(block, key)? } else { V::Nil };
        if !tb.is_block() {
            return Ok(default);
        }
        let Some(eval) = eval_of(c)? else { return Ok(default) };
        trigger(&eval, &c.lv(&tb)?, "country", Value::Number(country))
    }

    /// `council.determine(country)`: CGovernment::DetermineCouncilorTypes (0x1c13780)
    fn determine(&self, c: &C, country: f64) -> R<f64> {
        let co = c.obj("country", country)?;
        let g = self.government(c, &co)?;
        if !g.truthy() {
            return Ok(0.0);
        }
        for id in self.positions(c, Some(country))? {
            c.wcall("remove", ("council_positions", id))?;
        }
        for k in ["council_positions", "picked_council_types"] {
            let l = self.list_block(c, &g, k)?;
            c.wcall("replace", (c.lv(&l)?, c.lua.create_table()?))?;
        }
        let mut n = 0.0;
        for (name, d) in self.ob().ordered_list(c, "common/governments/councilors")? {
            let b = c.get(&d, "block")?;
            if self.holds(c, country, &b, "possible", true)? && !self.holds(c, country, &b, "optional", true)? && self.add_position(c, country, &V::Str(name))?.is_some() {
                n += 1.0;
            }
        }
        Ok(n)
    }

    fn unlocked(&self, c: &C, g: &V) -> R<f64> {
        Ok(c.field(g, "unlocked_civic_council_slots")?.num().unwrap_or(0.0))
    }

    /// `council.seat(position, leader)`: CLeaderLocation::SetLeader (0x1d3c760) on a council
    /// position [V for the form: the 2200.01.11 save]
    fn seat(&self, c: &C, pid: &V, lid: &V) -> R<bool> {
        let p = c.obj_of("council_positions", idn(pid))?;
        let l = c.obj_of("leaders", idn(lid))?;
        if !p.truthy() || !l.truthy() {
            return Ok(false);
        }
        let old = c.field(&p, "leader")?.num();
        if let Some(old) = old {
            if !lid.lua_eq(&V::Num(old)) && old != NO_ID {
                let ol = c.obj("leaders", old)?;
                if ol.truthy() {
                    if let Some(pos) = entry_pos(c, &ol, "council_location")? {
                        c.remove_entry(&ol, pos)?;
                    }
                }
            }
        }
        c.set(&p, "leader", lid)?;
        let loc = c.new_block()?;
        c.append(&loc, "type", &V::s("council_position"))?;
        c.append(&loc, "assignment", &V::s("none"))?;
        c.append(&loc, "id", pid)?;
        c.append(&loc, "position", &V::Num(0.0))?;
        match entry_pos(c, &l, "council_location")? {
            Some(pos) => {
                c.set_entry(&l, pos, &loc)?;
            }
            None => {
                let pos = after_keys(c, &l, &["location", "tier"])?;
                c.insert(&l, pos, "council_location", &loc)?;
            }
        }
        let eval = eval_of(c)?;
        self.ob().draw(c)?;
        if let Some(eval) = eval {
            self.ob().on_action(c, "on_leader_assigned", scope_v(&eval, "leader", c.lv(lid)?)?, Value::Nil)?;
        }
        Ok(true)
    }

    /// `council.fill(country)`: the end of InitEmpireShared (0x262a605) [V; the rule's trigger:
    /// leaders.lua]
    fn fill(&self, c: &C, country: f64) -> R<f64> {
        let co = c.obj("country", country)?;
        if !co.truthy() {
            return Ok(0.0);
        }
        let require: Function = c.lua.globals().get("require")?;
        if let Ok(Value::Table(l)) = require.call::<Value>("engine.leaders") {
            if let Value::Function(f) = l.get::<Value>("can_change_councilors")? {
                if !truthy(&f.call::<Value>(country)?) {
                    return Ok(0.0);
                }
            }
        }
        let eval = eval_of(c)?;
        let mut n = 0.0;
        for pid in self.positions(c, Some(country))? {
            let p = c.obj("council_positions", pid)?;
            if !p.truthy() {
                continue;
            }
            let ty = c.field(&p, "type")?;
            let tk = match &ty {
                V::Str(s) => s.to_string(),
                V::Num(x) => crate::world::lua_tostring(*x),
                _ => String::new(),
            };
            let d = c.def("common/governments/councilors", &tk)?;
            let held = c.field(&p, "leader")?.num();
            let Some(d) = d else { continue };
            if held.is_some_and(|h| h != NO_ID) {
                continue;
            }
            for v in c.list(&c.field(&co, "owned_leaders")?)? {
                let Some(lid) = crate::world::lua_tonumber(v.as_bytes()) else { continue };
                let l = c.obj("leaders", lid)?;
                if l.truthy() && c.field(&l, "council_location")?.is_nil() && c.field(&co, "ruler")?.num() != Some(lid) {
                    let mut ok = true;
                    let ip = c.dfield(&c.get(&d, "block")?, "is_leader_possible")?;
                    if let (true, Some(eval)) = (ip.is_block(), &eval) {
                        ok = trigger(eval, &c.lv(&ip)?, "leader", Value::Number(lid))?;
                    }
                    if ok {
                        self.seat(c, &V::Num(pid), &V::Num(lid))?;
                        n += 1.0;
                        break;
                    }
                }
            }
        }
        Ok(n)
    }
}

fn num_arg(a: &MultiValue, i: usize, what: &str) -> R<f64> {
    match arg(a, i) {
        Value::Number(n) => Ok(n),
        Value::Integer(n) => Ok(n as f64),
        v => Err(mlua::Error::RuntimeError(format!("objects_leaders.{what}: a number expected, got {}", v.type_name()))),
    }
}

fn one(v: Value) -> MultiValue {
    MultiValue::from_vec(vec![v])
}

/// The Lua module (`engine.script.objects_leaders`): its functions and appliers.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let ld = Rc::new(Ld { ob: ob.clone() });
    let m = lua.create_table()?;
    ob.m.set("leaders", m.clone())?;
    let council = lua.create_table()?;
    m.set("council", council.clone())?;

    macro_rules! f {
        ($t:expr, $name:literal, |$s:ident, $c:ident, $a:ident| $body:expr) => {{
            let $s = ld.clone();
            $t.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $s.ob.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    f!(m, "today_text", |s, c, a| {
        let _ = &a;
        Ok(one(c.str(&s.today_text(&c)?)?))
    });
    f!(m, "random_name", |s, c, a| {
        let g = c.v(arg(&a, 1)).num().unwrap_or(0.0) as u8;
        Ok(one(c.lv(&s.random_name(&c, &c.v(arg(&a, 0)), g)?)?))
    });
    f!(m, "create", |s, c, a| {
        let Value::Table(t) = arg(&a, 0) else { return Err(mlua::Error::RuntimeError("leaders.create: a table expected".into())) };
        Ok(one(s.create(&c, &t)?.map_or(Value::Nil, Value::Number)))
    });
    f!(m, "initialize_policies", |s, c, a| Ok(one(Value::Number(s.initialize_policies(&c, arg(&a, 0))?))));
    f!(council, "positions", |s, c, a| {
        let l = s.positions(&c, c.v(arg(&a, 0)).num().filter(|_| matches!(arg(&a, 0), Value::Number(_) | Value::Integer(_))))?;
        let t = c.lua.create_table()?;
        for (i, x) in l.into_iter().enumerate() {
            t.raw_set(i + 1, x)?;
        }
        Ok(one(Value::Table(t)))
    });
    f!(council, "determine", |s, c, a| Ok(one(Value::Number(s.determine(&c, num_arg(&a, 0, "determine")?)?))));
    f!(council, "seat", |s, c, a| Ok(one(Value::Boolean(s.seat(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    f!(council, "fill", |s, c, a| Ok(one(Value::Number(s.fill(&c, num_arg(&a, 0, "fill")?)?))));

    {
        let s = ld.clone();
        ob.register(lua, "create_leader", move |ob, c, t| {
            if !tv(c, &t, "kind")?.eq_str("country") {
                return ob.skipped("create_leader", "not a country");
            }
            let a = c.lua.create_table()?;
            a.set("country", t.get::<Value>("id")?)?;
            for k in ["class", "species", "name", "gender", "skill", "age", "traits", "hidden", "skip_background"] {
                a.set(k, t.get::<Value>(k)?)?;
            }
            match s.create(c, &a)? {
                Some(lid) => ob.applied("create_leader", Value::Number(lid)),
                None => ob.skipped("create_leader", "not made"),
            }
        })?;
    }
    // set_owner = <country> on a leader (CSetOwnerEffect 0x36e0a80 -> CLeader::SetOwner
    // 0x990c40) [V]
    {
        let s = ld.clone();
        ob.register(lua, "set_leader_owner", move |ob, c, t| {
            let id = tv(c, &t, "id")?;
            let country = tv(c, &t, "country")?;
            let l = c.obj_of("leader", idn(&id))?;
            let co = c.obj_of("country", idn(&country))?;
            if !l.truthy() || !co.truthy() {
                return ob.skipped("set_owner", "no leader or country");
            }
            let old = c.field(&l, "country")?.num();
            if let Some(old) = old {
                let oc = c.obj("country", old)?;
                let owned = if oc.truthy() { c.field(&oc, "owned_leaders")? } else { V::Nil };
                if owned.is_block() {
                    c.remove_value(&owned, &id)?;
                }
                let idx: Table = c.w.get("leaders_of")?;
                if let Value::Table(lo) = idx.get::<Value>(old)? {
                    let remove: Function = c.lua.globals().get::<Table>("table")?.get("remove")?;
                    for i in (1..=lo.raw_len()).rev() {
                        if c.v(lo.raw_get::<Value>(i)?).lua_eq(&id) {
                            remove.call::<()>((lo.clone(), i))?;
                        }
                    }
                }
            }
            c.set(&l, "country", &country)?;
            s.append_owned(c, idn(&country).unwrap_or(NO_ID), idn(&id).unwrap_or(NO_ID))?;
            ob.applied("set_owner", Value::Nil)
        })?;
    }
    // set_leader = <leader> on a fleet (CFleet::SetLeader 0x29424d0) [V]
    {
        let s = ld.clone();
        ob.register(lua, "set_fleet_leader", move |ob, c, t| {
            let leader = tv(c, &t, "leader")?;
            let f = c.obj_of("fleet", idn(&tv(c, &t, "id")?))?;
            let l = c.obj_of("leaders", idn(&leader))?;
            if !f.truthy() || !l.truthy() {
                return ob.skipped("set_leader", "no fleet or leader");
            }
            let ship = c.list(&c.field(&f, "ships")?)?.first().and_then(|x| crate::world::lua_tonumber(x.as_bytes()));
            s.set_location(c, &l, "ship", &V::Num(ship.unwrap_or(NO_ID)))?;
            c.set(&f, "leader", &leader)?;
            let eval = eval_of(c)?;
            ob.draw(c)?;
            if let Some(eval) = eval {
                ob.on_action(c, "on_leader_assigned", scope_v(&eval, "leader", c.lv(&leader)?)?, Value::Nil)?;
            }
            ob.applied("set_leader", Value::Nil)
        })?;
    }
    // assign_leader on a planet or colony: the colony's governor (`governor`), the leader's
    // location `type = planet` with the colony's id (the save's form) [V for the draws]
    {
        let s = ld.clone();
        ob.register(lua, "assign_leader", move |ob, c, t| {
            let leader = tv(c, &t, "leader")?;
            let l = c.obj_of("leaders", idn(&leader))?;
            if !l.truthy() {
                return ob.skipped("assign_leader", "no leader");
            }
            let eval = eval_of(c)?;
            let kind = tv(c, &t, "kind")?;
            let id = tv(c, &t, "id")?;
            if kind.eq_str("planet") || kind.eq_str("colony") {
                let cid = if kind.eq_str("colony") {
                    id
                } else {
                    match idn(&id) {
                        Some(p) => c.index("planet_colony", p)?,
                        None => V::Nil,
                    }
                };
                let col = if cid.truthy() { c.obj_of("colony", idn(&cid))? } else { V::Nil };
                if !col.truthy() {
                    return ob.skipped("assign_leader", "no colony");
                }
                s.set_location(c, &l, "planet", &cid)?;
                c.set(&col, "governor", &leader)?;
            } else if kind.eq_str("fleet") {
                let a = c.lua.create_table()?;
                a.set("id", c.lv(&id)?)?;
                a.set("leader", c.lv(&leader)?)?;
                return ob.effect(c, "set_fleet_leader", a);
            } else {
                return ob.skipped("assign_leader", "scope");
            }
            ob.draw(c)?;
            if let Some(eval) = eval {
                ob.on_action(c, "on_leader_assigned", scope_v(&eval, "leader", c.lv(&leader)?)?, Value::Nil)?;
            }
            ob.applied("assign_leader", Value::Nil)
        })?;
    }
    // set_policy = { policy option cooldown } (CSetPolicyEffect 0x375fbd0 ->
    // CCountry::ChangePolicy 0x2399b40) [V]
    {
        let s = ld.clone();
        ob.register(lua, "set_policy", move |ob, c, t| {
            let id: Value = t.get("id")?;
            let policy = tv(c, &t, "policy")?;
            let option = tv(c, &t, "option")?;
            let co = c.obj_of("country", idn(&c.v(id.clone())))?;
            let known = match policy.text() {
                Some(p) => c.def("common/policies", p)?.is_some(),
                None => false,
            };
            if !co.truthy() || !known {
                return ob.skipped("set_policy", "no country or policy");
            }
            let mut old = V::Nil;
            let e = match s.policy_entry(c, &co, &policy)? {
                Some(e) => {
                    old = c.field(&e, "selected")?.unq();
                    c.set(&e, "selected", &option)?;
                    e
                }
                None => s.push_policy(c, &co, &policy, &option)?,
            };
            if tv(c, &t, "cooldown")?.truthy() {
                let today = V::s(&s.today_text(c)?);
                if !c.field(&e, "date")?.is_nil() {
                    c.set(&e, "date", &today)?;
                } else {
                    c.append_q(&e, "date", &today, true)?;
                }
            }
            if old.lua_eq(&option) {
                return ob.applied("set_policy", Value::Nil);
            }
            if old.truthy() {
                s.run_option_effect(c, &policy, &old, "on_disabled", id.clone())?;
            }
            s.run_option_effect(c, &policy, &option, "on_enabled", id.clone())?;
            let seed = ob.draw(c)?;
            if let Some(eval) = eval_of(c)? {
                let r = (|| -> R<()> {
                    let events = c.require("simscript.events")?;
                    let sr = c.require("engine.script.scope_random")?;
                    let rng: Value = sr.get::<Function>("new")?.call(seed)?;
                    events.get::<Function>("on_action")?.call::<()>(("on_policy_changed", scope_v(&eval, "country", id.clone())?, Value::Nil, rng))
                })();
                if r.is_err() {
                    ob.err("on_policy_changed")?;
                }
            }
            ob.applied("set_policy", Value::Nil)
        })?;
    }
    // add_council_agenda_progress (0x376b3b0 -> CGovernment::AddCouncilAgendaProgress): the
    // government's council_agenda_progress plus the value, floored at 0 [V]
    ob.register(lua, "add_council_agenda_progress", |ob, c, t| {
        let co = c.obj_of("country", idn(&tv(c, &t, "id")?))?;
        let gov = if co.truthy() { c.field(&co, "government")? } else { V::Nil };
        if !gov.is_block() {
            return ob.skipped("add_council_agenda_progress", "no government");
        }
        let amount = tv(c, &t, "amount")?;
        let amount = if amount.truthy() { super::objects::need_num(&amount, "amount")? } else { 0.0 };
        let v = c.field(&gov, "council_agenda_progress")?.num().unwrap_or(0.0) + amount;
        c.set(&gov, "council_agenda_progress", &V::Num(if v > 0.0 { v } else { 0.0f64.max(v) }))?;
        ob.applied("add_council_agenda_progress", Value::Nil)
    })?;
    // unlock_council_slots = N (CUnlockCouncilSlot::ExecuteActual 0x3715700) [V]
    {
        let s = ld.clone();
        ob.register(lua, "unlock_council_slots", move |ob, c, t| {
            let co = c.obj_of("country", idn(&tv(c, &t, "id")?))?;
            let g = s.government(c, &co)?;
            if !g.truthy() {
                return ob.skipped("unlock_council_slots", "no government");
            }
            if !tv(c, &t, "paragons")?.truthy() {
                return ob.applied("unlock_council_slots", c.str("no Galactic Paragons")?);
            }
            let amount = tv(c, &t, "amount")?;
            let amount = if amount.truthy() { super::objects::need_num(&amount, "amount")? } else { 0.0 };
            c.set(&g, "unlocked_civic_council_slots", &V::Num(s.unlocked(c, &g)? + amount))?;
            ob.applied("unlock_council_slots", Value::Nil)
        })?;
    }
    // set_council_position_to_council = <type> (CSetCouncilPositionToCouncil 0x3715bf0) [V; the
    // civic's check not modelled]
    {
        let s = ld.clone();
        ob.register(lua, "set_council_position_to_council", move |ob, c, t| {
            let id = tv(c, &t, "id")?;
            let ctype = tv(c, &t, "ctype")?;
            let co = c.obj_of("country", idn(&id))?;
            let g = s.government(c, &co)?;
            let known = match ctype.text() {
                Some(k) => c.def("common/governments/councilors", k)?.is_some(),
                None => false,
            };
            if !g.truthy() || !known {
                return ob.skipped("set_council_position_to_council", "no government or type");
            }
            let picked = c.list(&c.field(&g, "picked_council_types")?)?;
            for p in &picked {
                if ctype.eq_str(super::lw::unq(p)) {
                    return ob.applied("set_council_position_to_council", c.str("picked")?);
                }
            }
            if picked.len() as f64 >= s.unlocked(c, &g)? {
                return ob.applied("set_council_position_to_council", c.str("no slot")?);
            }
            s.add_position(c, idn(&id).unwrap_or(NO_ID), &ctype)?;
            ob.applied("set_council_position_to_council", Value::Nil)
        })?;
    }
    // set_council_position = <type> (CSetCouncilPosition 0x37b32f0, a leader): the leader seated
    // in its owner's position of that type
    {
        let s = ld.clone();
        ob.register(lua, "set_council_position", move |ob, c, t| {
            let leader = tv(c, &t, "leader")?;
            let ctype = tv(c, &t, "ctype")?;
            let l = c.obj_of("leaders", idn(&leader))?;
            let country = if l.truthy() { c.field(&l, "country")?.num() } else { None };
            let Some(country) = country else {
                return ob.skipped("set_council_position", "no leader");
            };
            for pid in s.positions(c, Some(country))? {
                let p = c.obj("council_positions", pid)?;
                if p.truthy() && c.field(&p, "type")?.lua_eq(&ctype) {
                    s.seat(c, &V::Num(pid), &leader)?;
                    return ob.applied("set_council_position", Value::Nil);
                }
            }
            let tostring: Function = c.lua.globals().get("tostring")?;
            let why: String = tostring.call(c.lv(&ctype)?)?;
            ob.skipped("set_council_position", &format!("no position {why}"))
        })?;
    }
    let _ = (text_is, lua_err_text);
    Ok(m)
}

//! Effects: `eval.effect` (a block, `if` chains, `break`), `effect1` (one statement: `EFF`, an
//! event, a scope, an iterator, a scripted effect, a flag, an engine effect without a model, a
//! miss) and `iterate_effect` (`every_` / `random_` / `ordered_`).

use mlua::{Table, Value};

use crate::script::core::{err, num, truthy, Skip, Sx, R, ITER_PARAMS, LIMIT_ONLY};
use crate::script::ctx::Ctx;
use crate::script::eval::iterator;
use crate::script::handlers::Handler;
use crate::script::scope::Scope;
use crate::script::tree::{Block, Lh, Stmt, Val};
use crate::script::value::lua_mod;

impl Sx {
    /// eval.effect(b, ctx, skip)
    pub fn effect(&self, b: &Block, ctx: &Ctx, skip: Skip) -> R<()> {
        let mut taken = false;
        for e in &b.stmts {
            if self.skips(skip, e)? {
                continue;
            }
            let lk = &*e.lk;
            if lk == "if" || lk == "else_if" || lk == "else" {
                if lk == "if" {
                    taken = false;
                }
                if !taken {
                    if let Some(v) = e.value.block() {
                        let holds = lk == "else"
                            || match v.limit() {
                                None => true,
                                Some(l) => self.trigger_val(l, ctx)?,
                            };
                        if holds {
                            taken = true;
                            self.effect(v, ctx, Skip::Static(LIMIT_ONLY))?;
                        }
                    }
                }
            } else {
                self.effect1(e, ctx)?;
            }
            if self.broke(ctx)? {
                return Ok(());
            }
        }
        Ok(())
    }

    pub fn effect_val(&self, v: &Val, ctx: &Ctx, skip: Skip) -> R<()> {
        match v.block() {
            Some(b) => self.effect(b, ctx, skip),
            None => Ok(()),
        }
    }

    /// effect1(e, ctx)
    pub fn effect1(&self, e: &Stmt, ctx: &Ctx) -> R<()> {
        self.runs.set(self.runs.get() + 1);
        let h: Value = self.eff.raw_get(&*e.lk)?;
        if truthy(&h) {
            let Value::Function(f) = &h else { return err(format!("attempt to call a {} value (EFF.{})", h.type_name(), e.lk)) };
            let shim = self.shims.borrow().get(&(f.to_pointer() as usize)).cloned();
            if let Some(Handler::Effect(h)) = shim {
                self.counts.rust_handlers.set(self.counts.rust_handlers.get() + 1);
                return h(self, e, ctx);
            }
            self.counts.lua_handlers.set(self.counts.lua_handlers.get() + 1);
            f.call::<()>((self.lh(&e.lua)?, self.twin(ctx)?, &*e.lk))?;
            return Ok(());
        }
        if truthy(&self.event_effect.raw_get::<Value>(&*e.lk)?) {
            let f: Value = self.m_get(&self.s.fire_event_effect)?;
            let Value::Function(f) = f else { return err("attempt to call field 'fire_event_effect' (a nil value)") };
            f.call::<()>((&*e.lk, self.lh(&e.lua)?, self.twin(ctx)?))?;
            return Ok(());
        }
        let (found, sc) = self.resolve(&e.key, ctx, Some(&e.lua))?;
        if found {
            if let (Some(sc), Some(v)) = (sc, e.value.block()) {
                self.effect(v, &self.push(ctx, Some(sc)), Skip::None)?;
            }
            return Ok(());
        }
        if let (Some((kind, lname)), Some(v)) = (iterator(&e.lk, &["every", "random", "ordered"]), e.value.block()) {
            return self.iterate_effect(kind, lname, e, v, ctx);
        }
        let def = self.db_def(&self.s.scripted_effects, &*e.key)?;
        if truthy(&def) {
            if e.value.text() == Some("no") {
                return Ok(());
            }
            let Some(body) = self.scripted_effect_body(e, &def)? else {
                self.miss("effect", &format!("instantiate {}", e.key), ctx, Some(&e.lua))?;
                return Ok(());
            };
            let Value::Table(d) = &def else { return err("a scripted effect's definition is not a table") };
            let file: Value = d.raw_get(&self.s.file)?;
            return self.effect(&body, &self.with_file(ctx, &file)?, Skip::None);
        }
        // set_<x>_flag / remove_<x>_flag = name
        let verb = if let Some(r) = e.lk.strip_prefix("set_") {
            r.strip_suffix("_flag").filter(|f| !f.is_empty()).map(|f| ("set", f))
        } else {
            None
        };
        let verb = verb.or_else(|| e.lk.strip_prefix("remove_").and_then(|r| r.strip_suffix("_flag")).filter(|f| !f.is_empty()).map(|f| ("remove", f)));
        if let (Some((verb, fk)), Some(t)) = (verb, e.value.text()) {
            let name = self.flag_name(t, ctx, Some(&e.lua))?;
            self.fn_count_script.call::<()>(())?;
            let sc = if fk != "global" { self.scope_value(&self.this(ctx)?) } else { Value::Nil };
            if verb == "set" {
                self.store_call("set_flag", (sc, name, Value::Nil))?;
            } else {
                self.store_call("remove_flag", (sc, name))?;
            }
            return Ok(());
        }
        if let (Some(fk), Some(v)) = (e.lk.strip_prefix("set_timed_").and_then(|r| r.strip_suffix("_flag")).filter(|f| !f.is_empty()), e.value.block()) {
            let mut name: Option<String> = None;
            let mut days = 0.0;
            for x in &v.stmts {
                match &*x.lk {
                    "flag" => {
                        name = match x.value.text() {
                            Some(t) => Some(self.flag_name(t, ctx, Some(&x.lua))?),
                            None => return err("attempt to index field 'text' (a nil value)"),
                        }
                    }
                    "days" => days = self.value(&x.value, ctx, Some(&x.lua))?,
                    "months" => days = self.value(&x.value, ctx, Some(&x.lua))? * 30.0,
                    "years" => days = self.value(&x.value, ctx, Some(&x.lua))? * 360.0,
                    _ => {}
                }
            }
            if let Some(name) = name {
                self.fn_count_script.call::<()>(())?;
                let sc = if fk != "global" { self.scope_value(&self.this(ctx)?) } else { Value::Nil };
                self.store_call("set_flag", (sc, name, days))?;
            }
            return Ok(());
        }
        if truthy(&self.db_def(&self.s.doc_effects, &*e.lk)?) {
            self.fn_unmodelled.call::<()>((&*e.lk, self.twin(ctx)?, self.lh(&e.lua)?))?;
            return Ok(());
        }
        self.miss("effect", &e.lk, ctx, Some(&e.lua))
    }

    /// iterate_effect(kind, lname, e, ctx): every_ / random_ / ordered_
    fn iterate_effect(&self, kind: &str, lname: &str, e: &Stmt, b: &Block, ctx: &Ctx) -> R<()> {
        let Some(list) = self.list_of(lname, b, ctx)? else {
            return self.miss("iterator", &format!("{kind}_{lname}"), ctx, Some(&e.lua));
        };
        let (mut limit, mut order_by, mut position, mut max, mut weights, mut inverse) = (None, None, 0.0, 1.0, None, false);
        for x in &b.stmts {
            match &*x.lk {
                "limit" => limit = Some(&x.value),
                "order_by" => order_by = Some(&x.value),
                "position" => position = self.value(&x.value, ctx, Some(&x.lua))?,
                "max" => max = self.value(&x.value, ctx, Some(&x.lua))?,
                "weights" if x.value.block().is_some() => weights = x.value.block(),
                "inverse" => inverse = x.value.text() != Some("no"),
                _ => {}
            }
        }
        let mut chosen: Vec<Scope> = Vec::new();
        for s2 in &list {
            let ok = match limit {
                None => true,
                Some(l) => self.trigger_val(l, &self.push(ctx, Some(s2.clone())))?,
            };
            if ok {
                chosen.push(s2.clone());
            }
        }
        // the scope random (simscript/handlers/creation.lua's eval.scope_iter)
        let sr: Value = self.m_get(&self.s.scope_iter)?;
        let sr = match sr {
            Value::Table(t) => Some(t),
            _ => None,
        };
        let lp: Option<Value> = match &sr {
            Some(t) => {
                let begin: mlua::Function = t.get("begin")?;
                Some(begin.call(self.twin(ctx)?)?)
            }
            None => None,
        };
        let draw = |sx: &Sx| -> R<f64> {
            match (&sr, &lp) {
                (Some(t), Some(l)) if truthy(l) => {
                    let d: mlua::Function = t.get("draw")?;
                    let v: Value = d.call(l.clone())?;
                    if truthy(&v) {
                        return num(&v);
                    }
                    num(&sx.e_call("rand", ())?)
                }
                _ => num(&sx.e_call("rand", ())?),
            }
        };
        if kind == "random" {
            if chosen.is_empty() {
                return Ok(());
            }
            if let Some(w) = weights {
                let mut ws = Vec::with_capacity(chosen.len());
                let mut total = 0.0;
                for s2 in &chosen {
                    let x = self.weight(w, &self.push(ctx, Some(s2.clone())), Some(1.0))?;
                    let x = (crate::script::value::lua_max(0.0, x) * 1000.0).floor();
                    ws.push(x);
                    total += x;
                }
                if total <= 0.0 {
                    return Ok(());
                }
                let mut r = lua_mod(draw(self)?, total);
                let mut pick = None;
                for (i, s2) in chosen.iter().enumerate() {
                    if r < ws[i] {
                        pick = Some(s2.clone());
                        break;
                    }
                    r -= ws[i];
                }
                if let Some(p) = pick {
                    chosen = vec![p];
                }
            } else {
                let i = lua_mod(draw(self)?, chosen.len() as f64);
                chosen = vec![chosen[i as usize].clone()];
            }
        } else if kind == "ordered" {
            let mut keyed = Vec::with_capacity(chosen.len());
            for (i, s2) in chosen.iter().enumerate() {
                let k = match order_by {
                    Some(o) => self.value(o, &self.push(ctx, Some(s2.clone())), Some(&e.lua))?,
                    None => 0.0,
                };
                keyed.push((s2.clone(), k, i));
            }
            // highest first; `inverse = yes` lowest first (ties in list order)
            keyed.sort_by(|a, b| {
                if a.1 != b.1 {
                    let less = if inverse { a.1 < b.1 } else { a.1 > b.1 };
                    if less {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                } else {
                    a.2.cmp(&b.2)
                }
            });
            chosen = Vec::new();
            let end = (keyed.len() as f64).min(position + max);
            let mut i = position + 1.0;
            while i <= end {
                if i.fract() != 0.0 || i < 1.0 {
                    return err("attempt to index a nil value (ordered_ position)");
                }
                chosen.push(keyed[i as usize - 1].0.clone());
                i += 1.0;
            }
        }
        for s2 in chosen {
            let c = self.push(ctx, Some(s2));
            if let (Some(t), Some(l)) = (&sr, &lp) {
                if truthy(l) {
                    let el: mlua::Function = t.get("element")?;
                    el.call::<()>((l.clone(), self.twin(&c)?, kind))?;
                }
            }
            self.effect(b, &c, Skip::Static(ITER_PARAMS))?;
        }
        Ok(())
    }
}

#[allow(dead_code)]
fn _t(_: &Table) {}

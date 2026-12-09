//! Triggers: `eval.trigger` (a block: the AND of its statements, `if` / `else_if` / `else`),
//! `trigger1` (one statement: `TRIG`, then a scope, an iterator, a scripted trigger, a flag, a
//! property, a miss), `holding` and `if_chain` (OR, NOT, calc_true_if), and the flags' names.

use std::rc::Rc;

use mlua::{Table, Value};

use crate::script::core::{err, truthy, Skip, Sx, R, ITER_PARAMS, LIMIT_ONLY};
use crate::script::ctx::Ctx;
use crate::script::handlers::Handler;
use crate::script::tree::{Block, Lh, Op, Stmt};

/// `any_<list>` / `count_<list>` / `every_<list>` ... : (the iterator, the list)
pub fn iterator<'a>(lk: &'a str, kinds: &[&'static str]) -> Option<(&'static str, &'a str)> {
    for k in kinds {
        if let Some(rest) = lk.strip_prefix(k) {
            if let Some(l) = rest.strip_prefix('_') {
                if !l.is_empty() {
                    return Some((k, l));
                }
            }
        }
    }
    None
}

impl Sx {
    /// eval.trigger(b, ctx, skip)
    pub fn trigger(&self, b: &Block, ctx: &Ctx, skip: Skip) -> R<bool> {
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
                            if !self.trigger(v, ctx, Skip::Static(LIMIT_ONLY))? {
                                return Ok(false);
                            }
                        }
                    }
                }
            } else if !self.trigger1(e, ctx)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// trigger1(e, ctx): one statement
    pub fn trigger1(&self, e: &Stmt, ctx: &Ctx) -> R<bool> {
        self.evals.set(self.evals.get() + 1);
        let h: Value = self.trig.raw_get(&*e.lk)?;
        match &h {
            Value::Nil | Value::Boolean(false) => self.trigger1_rest(e, ctx),
            Value::Function(f) => {
                let shim = self.shims.borrow().get(&(f.to_pointer() as usize)).cloned();
                if let Some(Handler::Trigger(h)) = shim {
                    self.counts.rust_handlers.set(self.counts.rust_handlers.get() + 1);
                    return h(self, e, ctx);
                }
                self.counts.lua_handlers.set(self.counts.lua_handlers.get() + 1);
                let r: Value = f.call((self.lh(&e.lua)?, self.twin(ctx)?, &*e.lk))?;
                Ok(truthy(&r))
            }
            other => err(format!("attempt to call a {} value (TRIG.{})", other.type_name(), e.lk)),
        }
    }

    /// trigger1_rest: a statement whose keyword has no handler in TRIG
    pub fn trigger1_rest(&self, e: &Stmt, ctx: &Ctx) -> R<bool> {
        let (found, sc) = self.resolve(&e.key, ctx, Some(&e.lua))?;
        if found {
            if let Some(t) = e.value.text() {
                // `owner = root`: the same scope
                let (f2, other) = self.resolve(t, ctx, Some(&e.lua))?;
                return Ok(f2 && sc.is_some() && sc == other);
            }
            let Some(sc) = sc else { return Ok(false) };
            return self.trigger_val(&e.value, &self.push(ctx, Some(sc)));
        }
        if let (Some((it, lname)), Some(v)) = (iterator(&e.lk, &["any", "count"]), e.value.block()) {
            match self.list_of(lname, v, ctx)? {
                Some(list) => {
                    if it == "any" {
                        for s2 in list {
                            if self.trigger(v, &self.push(ctx, Some(s2)), Skip::Static(ITER_PARAMS))? {
                                return Ok(true);
                            }
                        }
                        return Ok(false);
                    }
                    let (mut op, mut want) = (Op::Ge, 1.0);
                    for x in &v.stmts {
                        if &*x.lk == "count" {
                            op = x.op;
                            want = if x.value.text() == Some("all") { -1.0 } else { self.value(&x.value, ctx, Some(&x.lua))? };
                        }
                    }
                    let (n, total) = self.count_items(lname, &list, v, ctx)?;
                    if want == -1.0 {
                        return Ok(n == total);
                    }
                    return Ok(op.compare(n, want));
                }
                None => {
                    self.miss("iterator", &e.lk, ctx, Some(&e.lua))?;
                    return Ok(false);
                }
            }
        }
        let def = self.db_def(&self.s.scripted_triggers, &*e.key)?;
        if truthy(&def) {
            return self.scripted_trigger(e, ctx, &def);
        }
        if let Some(fk) = e.lk.strip_prefix("has_").and_then(|r| r.strip_suffix("_flag")) {
            // has_policy_flag: the country's policies, not a script flag
            if !fk.is_empty() && fk != "policy" {
                if let Some(t) = e.value.text() {
                    let name = self.flag_name(t, ctx, Some(&e.lua))?;
                    let sc = if fk == "global" { Value::Nil } else { self.scope_value(&self.this(ctx)?) };
                    return self.store_call("has_flag", (sc, name));
                }
            }
        }
        if e.value.text().is_some() {
            if let Some(p) = self.property(&e.lk)? {
                self.counts.lua_handlers.set(self.counts.lua_handlers.get() + 1);
                let r: Value = p.call((self.lh(&e.lua)?, self.twin(ctx)?, &*e.lk))?;
                return Ok(truthy(&r));
            }
        }
        if e.lk.starts_with('@') || e.lk.starts_with('$') {
            let first: String = e.key.chars().take(1).collect();
            self.miss("trigger", &format!("unresolved {first}"), ctx, Some(&e.lua))?;
            return Ok(false);
        }
        self.miss("trigger", &e.lk, ctx, Some(&e.lua))?;
        Ok(false)
    }

    /// M.property(lk): the property trigger's function, or nil
    fn property(&self, lk: &str) -> R<Option<mlua::Function>> {
        let p = self.m_get(&self.s.property)?;
        let Value::Function(p) = p else { return err("eval.property is not a function") };
        match p.call::<Value>(lk)? {
            Value::Function(f) => Ok(Some(f)),
            _ => Ok(None),
        }
    }

    /// M.store.<name>(args) (the store may be a table with a metatable: objects_galaxy's)
    pub fn store_call(&self, name: &str, args: impl mlua::IntoLuaMulti) -> R<bool> {
        let store: Value = self.m_get(&self.s.store)?;
        let Value::Table(store) = store else { return err("eval.store is not a table") };
        let f: mlua::Function = store.get(name)?;
        Ok(truthy(&f.call::<Value>(args)?))
    }

    /// eval.lua's scripted_call(def, name, e, kind) for this statement and definition, once
    fn scripted_body(&self, e: &Stmt, def: &Value, kind: &str, yes: bool) -> R<Option<Rc<Block>>> {
        let Value::Table(d) = def else { return err("a scripted definition is not a table") };
        let dp = d.to_pointer() as usize;
        {
            let m = e.memo.borrow();
            if yes {
                if let Some((p, _, b)) = &m.scripted_only {
                    if *p == dp {
                        return Ok(b.clone());
                    }
                }
            } else if let Some((p, b)) = &m.scripted {
                if *p == dp {
                    return Ok(b.clone());
                }
            }
        }
        let arg = if yes { self.yes_stmt.clone() } else { self.lh(&e.lua)? };
        let r: Value = self.fn_scripted_call.call((def.clone(), &*e.key, arg, kind))?;
        let b = match r {
            Value::Table(t) => Some(self.block(&t)?),
            _ => None,
        };
        let mut m = e.memo.borrow_mut();
        if yes {
            m.scripted_only = Some((dp, None, b.clone()));
        } else {
            m.scripted = Some((dp, b.clone()));
        }
        Ok(b)
    }

    fn scripted_trigger(&self, e: &Stmt, ctx: &Ctx, def: &Value) -> R<bool> {
        let Value::Table(d) = def else { return err("a scripted trigger's definition is not a table") };
        let file: Value = d.raw_get(&self.s.file)?;
        // `pop_amount > 10`: a scripted trigger whose body is one count iterator, compared as a
        // number
        if let Some(tv) = e.value.text() {
            if tv != "yes" && tv != "no" {
                let body = self.scripted_body(e, def, "trigger", true)?;
                let only = match &body {
                    Some(b) if b.stmts.len() == 1 => Some(b.stmts[0].clone()),
                    _ => None,
                };
                if let Some(o) = only {
                    if let Some(v) = o.value.block() {
                        let n = self.count_value(&o.lk, v, &self.with_file(ctx, &file)?)?;
                        if let Some(n) = n {
                            return Ok(e.op.compare(n, self.value(&e.value, ctx, Some(&e.lua))?));
                        }
                    }
                }
            }
        }
        let Some(body) = self.scripted_body(e, def, "trigger", false)? else {
            self.miss("trigger", &format!("instantiate {}", e.key), ctx, Some(&e.lua))?;
            return Ok(false);
        };
        let mut r = self.trigger(&body, &self.with_file(ctx, &file)?, Skip::None)?;
        if e.value.text() == Some("no") {
            r = !r;
        }
        Ok(r)
    }

    /// The scripted effect's instance for this statement (effects: `scripted_call(def, key, e,
    /// "effect")`)
    pub fn scripted_effect_body(&self, e: &Stmt, def: &Value) -> R<Option<Rc<Block>>> {
        self.scripted_body(e, def, "effect", false)
    }

    /// flag_name(text, ctx, e): `name@<scope>` with the scope's id
    pub fn flag_name(&self, text: &str, ctx: &Ctx, e: Option<&Lh>) -> R<String> {
        // ^(.-)@(.+)$: the first @ with something after it
        let mut split = None;
        for (i, c) in text.char_indices() {
            if c == '@' && i + 1 < text.len() {
                split = Some(i);
                break;
            }
        }
        if let Some(i) = split {
            let (base, rf) = (&text[..i], &text[i + 1..]);
            if !rf.starts_with('[') {
                let (found, sc) = self.resolve(rf, ctx, e)?;
                if found {
                    let id = match &sc {
                        None => "none".to_string(),
                        Some(s) => match self.id_of(s)? {
                            Value::Number(n) => crate::world::lua_tostring(n),
                            Value::Integer(n) => n.to_string(),
                            Value::String(t) => t.to_string_lossy().to_string(),
                            Value::Nil => return err("attempt to concatenate field 'id' (a nil value)"),
                            other => return err(format!("attempt to concatenate a {} value", other.type_name())),
                        },
                    };
                    return Ok(format!("{base}@{id}"));
                }
            }
        }
        Ok(text.to_string())
    }

    /// if_chain(stmts, i, ctx): an `if` with the `else_if` / `else` after it, one trigger of its
    /// block: its result, and the index after the chain
    pub fn if_chain(&self, stmts: &[Rc<Stmt>], mut i: usize, ctx: &Ctx) -> R<(bool, usize)> {
        let (mut result, mut taken) = (true, false);
        loop {
            let e = &stmts[i];
            let lk = &*e.lk;
            if !taken {
                if let Some(v) = e.value.block() {
                    let holds = lk == "else"
                        || match v.limit() {
                            None => true,
                            Some(l) => self.trigger_val(l, ctx)?,
                        };
                    if holds {
                        taken = true;
                        result = self.trigger(v, ctx, Skip::Static(LIMIT_ONLY))?;
                    }
                }
            }
            let j = i + 1;
            let nk = stmts.get(j).map(|s| &*s.lk);
            if lk == "else" || (nk != Some("else_if") && nk != Some("else")) {
                return Ok((result, j));
            }
            i = j;
        }
    }

    /// holding(b, ctx, first_only, skip): how many of the block's triggers hold (an if chain one)
    pub fn holding(&self, b: &Block, ctx: &Ctx, first_only: bool, skip: Skip) -> R<u32> {
        let (mut n, mut i) = (0, 0);
        while i < b.stmts.len() {
            let x = &b.stmts[i];
            let lk = &*x.lk;
            let r;
            if lk == "if" {
                let (rr, j) = self.if_chain(&b.stmts, i, ctx)?;
                r = rr;
                i = j;
            } else {
                r = !self.skips(skip, x)? && lk != "else_if" && lk != "else" && self.trigger1(x, ctx)?;
                i += 1;
            }
            if r {
                n += 1;
                if first_only {
                    return Ok(n);
                }
            }
        }
        Ok(n)
    }

    /// holding on a value (a text: no statements)
    pub fn holding_val(&self, v: &crate::script::tree::Val, ctx: &Ctx, first_only: bool, skip: Skip) -> R<u32> {
        match v.block() {
            Some(b) => self.holding(b, ctx, first_only, skip),
            None => Ok(0),
        }
    }
}

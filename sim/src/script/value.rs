//! Values: `eval.value`, `value_text` (numbers, yes/no, `@variables`, `@[ inline math ]`,
//! `value:...`, `trigger:...`, `modifier:...`, variables behind a scope chain), `apply_ops` (a value
//! block's operations), `script_value`, `weight`, `complex_trigger_modifier`, `trigger_value`, and
//! the iterators' counts (`count_items`, `count_value`).

use std::rc::Rc;

use mlua::{Table, Value};

use crate::script::core::{err, num, truthy, Skip, Sx, R, ITER_PARAMS, VALUE_OPS};
use crate::script::ctx::{Ctx, F};
use crate::script::scope::Scope;
use crate::script::tree::{Block, Lh, Text, Val};

/// What a value text is (compile.lua's make_vt).
pub enum Vt {
    Num(f64),
    Math(Rc<str>),
    Var(Rc<str>),
    Value(Rc<str>),
    Trigger { name: Rc<str>, lower: Rc<str> },
    Modifier(Rc<str>),
    Chain { chain: Rc<str>, last: Rc<str> },
    Plain,
}

impl Vt {
    pub fn of(t: &str) -> Vt {
        if let Some(n) = crate::world::lua_tonumber(t.as_bytes()) {
            return Vt::Num(n);
        }
        if t == "yes" {
            return Vt::Num(1.0);
        }
        if t == "no" {
            return Vt::Num(0.0);
        }
        if let Some(rest) = t.strip_prefix('@') {
            if rest.starts_with('[') || rest.starts_with("\\[") {
                return Vt::Math(Rc::from(t));
            }
            return Vt::Var(Rc::from(rest));
        }
        if let Some(spec) = t.strip_prefix("value:") {
            return Vt::Value(Rc::from(spec));
        }
        if let Some(name) = t.strip_prefix("trigger:") {
            return Vt::Trigger { name: Rc::from(name), lower: Rc::from(name.to_ascii_lowercase().as_str()) };
        }
        if let Some(m) = t.strip_prefix("modifier:") {
            return Vt::Modifier(Rc::from(m));
        }
        // `^(.*)%.([^%.]+)$`: the last dot, with something after it
        if let Some(p) = t.rfind('.') {
            if p + 1 < t.len() {
                return Vt::Chain { chain: Rc::from(&t[..p]), last: Rc::from(&t[p + 1..]) };
            }
        }
        Vt::Plain
    }
}

/// Lua's `%` on numbers
pub fn lua_mod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

/// math.max / math.min as LuaJIT computes them (the first argument unless the other is greater /
/// smaller)
pub fn lua_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}
pub fn lua_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

impl Sx {
    fn vt_of_text(&self, t: &Text) -> Rc<Vt> {
        t.memo.get_or_init(|| Rc::new(Vt::of(&t.s))).clone()
    }

    fn vt_of_str(&self, t: &str) -> Rc<Vt> {
        if let Some(v) = self.cache.borrow().texts.get(t) {
            return v.clone();
        }
        let v = Rc::new(Vt::of(t));
        let mut c = self.cache.borrow_mut();
        if c.texts.len() > 100_000 {
            c.texts.clear();
        }
        c.texts.insert(t.to_string(), v.clone());
        v
    }

    /// eval.value(v, ctx, e)
    pub fn value(&self, v: &Val, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        match v {
            Val::Text(t) => self.value_text_vt(&t.s, &self.vt_of_text(t), ctx, e),
            Val::Block(b) => self.apply_ops(b, ctx, 0.0, false),
        }
    }

    /// eval.value_text(t, ctx, e)
    pub fn value_text(&self, t: &str, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        let vt = self.vt_of_str(t);
        self.value_text_vt(t, &vt, ctx, e)
    }

    /// A scripted variable's text: the file's (ctx.file) or the global one (eval.lua's var_raw)
    fn var_raw(&self, name: &str, ctx: &Ctx) -> R<Option<Rc<str>>> {
        let file = self.field(ctx, F::File)?;
        let fkey = match &file {
            Value::String(s) => s.to_string_lossy().to_string(),
            _ => String::from("\u{0}"),
        };
        let key = (fkey, name.to_string());
        if let Some(v) = self.cache.borrow().vars.get(&key) {
            return Ok(v.clone());
        }
        let mut v: Value = Value::Nil;
        if let Value::String(_) = &file {
            let filevars: mlua::Function = self.db.raw_get(&self.s.filevars)?;
            let fv: Value = filevars.call(file.clone())?;
            if let Value::Table(fv) = fv {
                v = fv.raw_get(name)?;
            }
        }
        if v.is_nil() {
            let g: Table = self.db.raw_get(&self.s.globalvars)?;
            v = g.raw_get(name)?;
        }
        let r = match &v {
            Value::Nil => None,
            Value::String(s) => Some(Rc::from(s.to_string_lossy().as_str())),
            Value::Number(n) => Some(Rc::from(crate::world::lua_tostring(*n).as_str())),
            other => return err(format!("a scripted variable is a {}", other.type_name())),
        };
        self.cache.borrow_mut().vars.insert(key, r.clone());
        Ok(r)
    }

    fn value_text_vt(&self, t: &str, vt: &Vt, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        match vt {
            Vt::Num(n) => Ok(*n),
            Vt::Math(s) => self.mathexpr(s, ctx, e),
            Vt::Var(name) => match self.var_raw(name, ctx)? {
                Some(raw) => self.value_text(&raw, ctx, e),
                None => {
                    self.miss("value", &format!("@{name}"), ctx, e)?;
                    Ok(0.0)
                }
            },
            Vt::Value(spec) => self.script_value_dyn(spec, ctx, e),
            Vt::Trigger { name, lower } => {
                let ev = self.lh_value(e)?;
                if let Value::Table(tv) = self.m_get(&self.s.trigger_values)? {
                    let f: Value = tv.raw_get(&**lower)?;
                    if let Value::Function(f) = f {
                        let r: Value = f.call((self.twin(ctx)?, ev))?;
                        return num(&r);
                    }
                }
                if let Value::Table(tv) = self.m_get(&self.s.tval)? {
                    // (not raw: an area's __index makes the entries of scripted triggers)
                    let f: Value = tv.get(&**name)?;
                    if let Value::Function(f) = f {
                        let r: Value = f.call((self.twin(ctx)?, ev))?;
                        if !r.is_nil() {
                            return num(&r);
                        }
                    }
                }
                self.miss("value", t, ctx, e)?;
                Ok(0.0)
            }
            Vt::Modifier(m) => {
                self.sync()?;
                let this = self.this_some(ctx)?;
                let (k, id) = self.kind_id(&this)?;
                num(&self.e_call("modifier", (k, id, &**m))?)
            }
            Vt::Chain { chain, last } => {
                let (found, s2) = self.resolve(chain, ctx, e)?;
                let (sc, name) = if found {
                    match s2 {
                        None => return Ok(0.0),
                        Some(s) => (Some(s), &**last),
                    }
                } else {
                    (self.this(ctx)?, t)
                };
                self.var_or_value(sc, name, t, ctx, e)
            }
            Vt::Plain => {
                let this = self.this(ctx)?;
                self.var_or_value(this, t, t, ctx, e)
            }
        }
    }

    /// a variable (M.store.getvar), else a script value of the text, else 0
    fn var_or_value(&self, sc: Option<Scope>, name: &str, t: &str, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        let v = self.getvar(&sc, name)?;
        if !v.is_nil() {
            return num(&v);
        }
        if truthy(&self.db_def(&self.s.script_values, t)?) {
            return self.script_value_dyn(t, ctx, e);
        }
        Ok(0.0)
    }

    /// M.store.getvar(sc, name)
    pub fn getvar(&self, sc: &Option<Scope>, name: &str) -> R<Value> {
        let store: Table = self.m_get(&self.s.store)?.as_table().cloned().ok_or_else(|| mlua::Error::RuntimeError("eval.store".into()))?;
        let f: mlua::Function = store.get("getvar")?;
        f.call((self.scope_value(sc), name))
    }

    /// M.script_value(spec, ctx, e) as the walker calls it: the module's (economy's script.with
    /// replaces it for a while), Rust's when it is the one installed
    pub fn script_value_dyn(&self, spec: &str, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        let f = self.m_get(&self.s.script_value)?;
        if let Value::Function(f) = &f {
            if f.to_pointer() as usize != self.mine.borrow().script_value {
                let ev = self.lh_value(e)?;
                let r: Value = f.call((spec, self.twin(ctx)?, ev))?;
                return num(&r);
            }
        }
        self.script_value(spec, ctx, e)
    }

    /// eval.script_value(spec, ctx, e): `name|PARAM|value|...`
    pub fn script_value(&self, spec: &str, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        // (spec .. "|"):gmatch("([^|]*)|")
        let parts: Vec<&str> = spec.split('|').collect();
        let name = parts[0];
        let def = self.db_def(&self.s.script_values, name)?;
        let Value::Table(def_t) = &def else {
            if truthy(&def) {
                return err("a script value's definition is not a table");
            }
            self.miss("value", &format!("value:{name}"), ctx, e)?;
            return Ok(0.0);
        };
        let dp = def_t.to_pointer() as usize;
        let memo = self.cache.borrow().script_values.get(spec).map(|(p, b, f)| (*p, b.clone(), f.clone()));
        let (block, file) = match memo {
            Some((p, b, f)) if p == dp => (b, f),
            _ => {
                let lua = self.lua()?;
                let args = lua.create_table()?;
                // for i = 2, #parts - 1, 2 (1-based): an argument's name and its value
                let mut idx = 1;
                let mut n = 0;
                while parts.len() >= 2 && idx <= parts.len() - 2 {
                    let key = parts[idx];
                    if !key.is_empty() {
                        let a = lua.create_table()?;
                        a.raw_set(1, key)?;
                        a.raw_set(2, parts.get(idx + 1).copied().unwrap_or(""))?;
                        n += 1;
                        args.raw_set(n, a)?;
                    }
                    idx += 2;
                }
                let inst: mlua::Function = self.db.raw_get(&self.s.instance)?;
                let r: Value = inst.call(("value", def_t.clone(), name, args))?;
                let b = match r {
                    Value::Table(t) => Some(self.block(&t)?),
                    _ => None,
                };
                let file = match def_t.raw_get::<Value>(&self.s.file)? {
                    Value::String(s) => Some(s.to_string_lossy().to_string()),
                    Value::Nil => None,
                    other => return err(format!("a script value's file is a {}", other.type_name())),
                };
                self.cache.borrow_mut().script_values.insert(spec.to_string(), (dp, b.clone(), file.clone()));
                (b, file)
            }
        };
        let Some(block) = block else {
            self.miss("value", &format!("instantiate {name}"), ctx, e)?;
            return Ok(0.0);
        };
        let file = match &file {
            Some(f) => Value::String(self.lua()?.create_string(f.as_bytes())?),
            None => Value::Nil,
        };
        let c = self.with_file(ctx, &file)?;
        self.apply_ops(&block, &c, 0.0, false)
    }

    /// M.pow(a, b): the handlers' (runtime.lua replaces it)
    fn pow(&self, a: f64, b: f64) -> R<f64> {
        let f: mlua::Function = self.m_get(&self.s.pow)?.as_function().cloned().ok_or_else(|| mlua::Error::RuntimeError("eval.pow".into()))?;
        num(&f.call::<Value>((a, b))?)
    }

    /// apply_ops(b, ctx, acc, only_ops): a value block's operations on acc
    pub fn apply_ops(&self, b: &Block, ctx: &Ctx, mut acc: f64, only_ops: bool) -> R<f64> {
        let mut taken = false;
        for e in &b.stmts {
            let k = &*e.lk;
            if only_ops && !VALUE_OPS.contains(&k) {
                continue;
            }
            match k {
                "base" | "value" | "set" => acc = self.value(&e.value, ctx, Some(&e.lua))?,
                "add" => acc += self.value(&e.value, ctx, Some(&e.lua))?,
                "subtract" => acc -= self.value(&e.value, ctx, Some(&e.lua))?,
                "mult" | "multiply" | "factor" => acc *= self.value(&e.value, ctx, Some(&e.lua))?,
                "divide" => {
                    let d = self.value(&e.value, ctx, Some(&e.lua))?;
                    if d != 0.0 {
                        acc /= d;
                    }
                }
                "modulo" => {
                    let d = self.value(&e.value, ctx, Some(&e.lua))?;
                    if d != 0.0 {
                        acc = lua_mod(acc, d);
                    }
                }
                "min" => acc = lua_max(acc, self.value(&e.value, ctx, Some(&e.lua))?),
                "max" => acc = lua_min(acc, self.value(&e.value, ctx, Some(&e.lua))?),
                "abs" => acc = acc.abs(),
                "pow" => {
                    let x = self.value(&e.value, ctx, Some(&e.lua))?;
                    acc = self.pow(acc, x)?;
                }
                "round" => acc = (acc + 0.5).floor(),
                "floor" => acc = acc.floor(),
                "ceiling" => acc = acc.ceil(),
                "modifier" if e.value.block().is_some() => {
                    let v = e.value.block().unwrap();
                    if self.trigger(v, ctx, Skip::Static(VALUE_OPS))? {
                        acc = self.apply_ops(v, ctx, acc, true)?;
                    }
                }
                "complex_trigger_modifier" if e.value.block().is_some() => {
                    acc = self.complex_trigger_modifier(e.value.block().unwrap(), ctx, acc, Some(&e.lua))?;
                }
                "if" | "else_if" | "else" => {
                    if k == "if" {
                        taken = false;
                    }
                    if !taken {
                        if let Some(v) = e.value.block() {
                            let holds = k == "else"
                                || match v.limit() {
                                    None => true,
                                    Some(l) => self.trigger_val(l, ctx)?,
                                };
                            if holds {
                                taken = true;
                                acc = self.apply_ops(v, ctx, acc, false)?;
                            }
                        }
                    }
                }
                "limit" | "weight" | "desc" | "display_name" => {}
                _ => {
                    let op: Value = match self.m_get(&self.s.value_op)? {
                        Value::Table(t) => t.raw_get(&*e.lk)?,
                        _ => Value::Nil,
                    };
                    if let Value::Function(f) = op {
                        let x = self.value(&e.value, ctx, Some(&e.lua))?;
                        acc = num(&f.call::<Value>((acc, x))?)?;
                        continue;
                    }
                    let n = match e.value.block() {
                        Some(v) => self.count_value(k, v, ctx)?,
                        None => None,
                    };
                    if let Some(n) = n {
                        acc = n;
                    } else {
                        let (found, sc) = self.resolve(&e.key, ctx, Some(&e.lua))?;
                        match (found, e.value.block()) {
                            (true, Some(v)) => {
                                if let Some(sc) = sc {
                                    acc = self.apply_ops(v, &self.push(ctx, Some(sc)), acc, false)?;
                                }
                            }
                            _ => self.miss("value op", k, ctx, Some(&e.lua))?,
                        }
                    }
                }
            }
        }
        Ok(acc)
    }

    /// eval.weight(b, ctx, base): ai_chance, mean_time_to_happen, random_list entries
    pub fn weight(&self, b: &Block, ctx: &Ctx, base: Option<f64>) -> R<f64> {
        let mut acc = base.unwrap_or(1.0);
        for e in &b.stmts {
            match &*e.lk {
                "base" | "factor" | "weight" | "days" => acc = self.value(&e.value, ctx, Some(&e.lua))?,
                "months" => acc = self.value(&e.value, ctx, Some(&e.lua))? * 30.0,
                "years" => acc = self.value(&e.value, ctx, Some(&e.lua))? * 360.0,
                "add" => acc += self.value(&e.value, ctx, Some(&e.lua))?,
                "multiply" | "mult" => acc *= self.value(&e.value, ctx, Some(&e.lua))?,
                "modifier" if e.value.block().is_some() => {
                    let v = e.value.block().unwrap();
                    if self.trigger(v, ctx, Skip::Static(VALUE_OPS))? {
                        for x in &v.stmts {
                            match &*x.lk {
                                "factor" | "multiply" | "mult" => acc *= self.value(&x.value, ctx, Some(&x.lua))?,
                                "add" => acc += self.value(&x.value, ctx, Some(&x.lua))?,
                                "subtract" => acc -= self.value(&x.value, ctx, Some(&x.lua))?,
                                _ => {}
                            }
                        }
                    }
                }
                "complex_trigger_modifier" if e.value.block().is_some() => {
                    acc = self.complex_trigger_modifier(e.value.block().unwrap(), ctx, acc, Some(&e.lua))?;
                }
                "complex_trigger_modifier" | "opinion_modifier" | "modifier" => self.miss("weight op", &e.lk, ctx, Some(&e.lua))?,
                _ => {}
            }
        }
        Ok(acc)
    }

    /// count_items(lname, list, block, ctx) -> n, total
    pub fn count_items(&self, lname: &str, list: &[Scope], block: &Block, ctx: &Ctx) -> R<(f64, f64)> {
        let amount: Value = self.amounts.raw_get(lname)?;
        let amount = match amount {
            Value::Table(t) => Some(t),
            _ => None,
        };
        let limit = block.limit();
        let (mut n, mut total) = (0.0, 0.0);
        for s2 in list {
            let w = match &amount {
                Some(a) => self.amount_weight(a, s2)?,
                None => 1.0,
            };
            total += w;
            let c2 = self.push(ctx, Some(s2.clone()));
            let ok = match limit {
                None => true,
                Some(l) => self.trigger_val(l, &c2)?,
            };
            if ok && self.trigger(block, &c2, Skip::Static(ITER_PARAMS))? {
                n += w;
            }
        }
        Ok((n, total))
    }

    /// count_value(key, block, ctx): the number a `count_<list> = { limit ... }` stands for
    pub fn count_value(&self, key: &str, block: &Block, ctx: &Ctx) -> R<Option<f64>> {
        let Some(lname) = key.strip_prefix("count_") else { return Ok(None) };
        if lname.is_empty() {
            return Ok(None);
        }
        let Some(list) = self.list_of(lname, block, ctx)? else { return Ok(None) };
        Ok(Some(self.count_items(lname, &list, block, ctx)?.0))
    }

    /// trigger_value(name, params, ctx, e): a numeric trigger's value with its parameters
    pub fn trigger_value(&self, name: &str, params: Option<&Rc<Block>>, ctx: &Ctx, e: Option<&Lh>) -> R<Option<f64>> {
        let key = name.to_ascii_lowercase();
        let lua = self.lua()?;
        let empty;
        let block: &Block = match params {
            Some(b) => b,
            None => {
                empty = self.block(&lua.create_table()?)?;
                &empty
            }
        };
        if let Some(n) = self.count_value(&key, block, ctx)? {
            return Ok(Some(n));
        }
        let se = lua.create_table()?;
        se.raw_set("op", "=")?;
        let kt = lua.create_table()?;
        kt.raw_set("text", name)?;
        se.raw_set("key", kt)?;
        se.raw_set("value", self.lh(&block.lua)?)?;
        if let Some(e) = e {
            let e = self.lh(e)?;
            se.raw_set("line", e.raw_get::<Value>("line")?)?;
            se.raw_set("file", e.raw_get::<Value>("file")?)?;
        }
        if let Value::Table(tv) = self.m_get(&self.s.trigger_values)? {
            if let Value::Function(f) = tv.raw_get::<Value>(key.as_str())? {
                return Ok(Some(num(&f.call::<Value>((self.twin(ctx)?, se))?)?));
            }
        }
        if let Value::Table(tv) = self.m_get(&self.s.tval)? {
            let mut f: Value = tv.get(name)?;
            if !truthy(&f) {
                f = tv.get(key.as_str())?;
            }
            if let Value::Function(f) = f {
                let r: Value = f.call((self.twin(ctx)?, se))?;
                return if r.is_nil() { Ok(None) } else { Ok(Some(num(&r)?)) };
            }
        }
        Ok(None)
    }

    /// complex_trigger_modifier = { trigger = ... trigger_scope = ... parameters = { } potential
    /// = { } mult = n min_value = n max_value = n mode = ... } in a value or a weight
    pub fn complex_trigger_modifier(&self, b: &Block, ctx: &Ctx, acc: f64, e: Option<&Lh>) -> R<f64> {
        let (mut name, mut scope, mut params, mut mode, mut potential, mut mult, mut lo, mut hi) = (None, None, None, None, None, None, None, None);
        for x in &b.stmts {
            match &*x.lk {
                "trigger" => name = x.value.text().map(|s| s.to_string()),
                "trigger_scope" => scope = Some(x.clone()),
                "parameters" => params = Some(&x.value),
                "mode" => mode = x.value.text().map(|s| s.to_string()),
                "potential" => potential = Some(&x.value),
                "mult" | "multiplier" => mult = Some(x.clone()),
                "min_value" => lo = Some(x.clone()),
                "max_value" => hi = Some(x.clone()),
                _ => {}
            }
        }
        let Some(name) = name else {
            self.miss("value op", "complex_trigger_modifier", ctx, e)?;
            return Ok(acc);
        };
        if let Some(Val::Block(p)) = potential {
            if !self.trigger(p, ctx, Skip::None)? {
                return Ok(acc);
            }
        }
        let mut c = ctx.clone();
        if let Some(s) = &scope {
            if let Some(t) = s.value.text() {
                let (found, sc) = self.resolve(t, ctx, Some(&s.lua))?;
                if !found {
                    self.miss("value op", "complex_trigger_modifier trigger_scope", ctx, Some(&s.lua))?;
                    return Ok(acc);
                }
                match sc {
                    None => return Ok(acc),
                    Some(sc) if sc.is_none() => return Ok(acc),
                    Some(sc) => c = self.push(ctx, Some(sc)),
                }
            }
        }
        let params = match params {
            Some(Val::Block(b)) => Some(b),
            _ => None,
        };
        let Some(mut v) = self.trigger_value(&name, params, &c, e)? else {
            self.miss("trigger value", &name.to_ascii_lowercase(), ctx, e)?;
            return Ok(acc);
        };
        if let Some(m) = &mult {
            v *= self.value(&m.value, ctx, Some(&m.lua))?;
        }
        if let Some(m) = &lo {
            v = lua_max(v, self.value(&m.value, ctx, Some(&m.lua))?);
        }
        if let Some(m) = &hi {
            v = lua_min(v, self.value(&m.value, ctx, Some(&m.lua))?);
        }
        let mode = mode.unwrap_or_else(|| "add".into()).to_ascii_lowercase();
        Ok(match mode.as_str() {
            "add" => acc + v,
            "subtract" => acc - v,
            "mult" | "multiply" | "factor" => acc * v,
            "divide" => {
                if v != 0.0 {
                    acc / v
                } else {
                    acc
                }
            }
            "set" => v,
            _ => {
                self.miss("complex_trigger_modifier mode", &mode, ctx, e)?;
                acc
            }
        })
    }

    /// inline math: @[ expr ] / @\[ expr ]
    pub fn mathexpr(&self, text: &str, ctx: &Ctx, e: Option<&Lh>) -> R<f64> {
        let s = text.strip_prefix("@\\[").or_else(|| text.strip_prefix("@[")).unwrap_or(text);
        let s = s.strip_suffix(']').unwrap_or(s);
        let mut p = MathParser { s: s.as_bytes(), pos: 0, sx: self, ctx, e, src: s };
        // (the Lua's pcall: any error, its own or of what it called, is a miss)
        match p.expr() {
            Ok(v) => Ok(v),
            Err(MathErr::Lua(_)) | Err(MathErr::Bad) => {
                self.miss("value", "inline math", ctx, e)?;
                Ok(0.0)
            }
        }
    }

    /// The truth of a value used as a trigger block (`limit = { ... }`; a text: no statements, true)
    pub fn trigger_val(&self, v: &Val, ctx: &Ctx) -> R<bool> {
        match v {
            Val::Block(b) => self.trigger(b, ctx, Skip::None),
            Val::Text(_) => Ok(true),
        }
    }
}

enum MathErr {
    /// an error the Lua's pcall would have caught: a miss
    Bad,
    /// an error of the Lua the walker called (also caught by the Lua's pcall: a miss too)
    Lua(mlua::Error),
}

struct MathParser<'a> {
    s: &'a [u8],
    pos: usize,
    sx: &'a Sx,
    ctx: &'a Ctx,
    e: Option<&'a Lh>,
    src: &'a str,
}

impl MathParser<'_> {
    fn skip(&mut self) {
        // %s: space and 	 
   

        while self.pos < self.s.len() && (self.s[self.pos] == b' ' || (9..=13).contains(&self.s[self.pos])) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> u8 {
        if self.pos < self.s.len() {
            self.s[self.pos]
        } else {
            0
        }
    }

    fn atom(&mut self) -> Result<f64, MathErr> {
        self.skip();
        let c = self.peek();
        if c == b'(' {
            self.pos += 1;
            let v = self.expr()?;
            self.skip();
            self.pos += 1;
            return Ok(v);
        } else if c == b'-' {
            self.pos += 1;
            return Ok(-self.atom()?);
        } else if c == b'|' {
            self.pos += 1;
            let v = self.expr()?;
            self.skip();
            self.pos += 1;
            return Ok(v.abs());
        }
        // ^%d+%.?%d*
        let start = self.pos;
        let mut i = self.pos;
        while i < self.s.len() && self.s[i].is_ascii_digit() {
            i += 1;
        }
        if i > start {
            if i < self.s.len() && self.s[i] == b'.' {
                i += 1;
            }
            while i < self.s.len() && self.s[i].is_ascii_digit() {
                i += 1;
            }
            self.pos = i;
            return crate::world::lua_tonumber(self.src[start..i].as_bytes()).ok_or(MathErr::Bad);
        }
        // ^@?[%w_]+
        let mut i = self.pos;
        if i < self.s.len() && self.s[i] == b'@' {
            i += 1;
        }
        let w0 = i;
        while i < self.s.len() && (self.s[i].is_ascii_alphanumeric() || self.s[i] == b'_') {
            i += 1;
        }
        if i > w0 {
            let id = &self.src[self.pos..i];
            self.pos = i;
            let name = format!("@{}", id.trim_start_matches('@'));
            return self.sx.value_text(&name, self.ctx, self.e).map_err(MathErr::Lua);
        }
        Err(MathErr::Bad)
    }

    fn term(&mut self) -> Result<f64, MathErr> {
        let mut v = self.atom()?;
        loop {
            self.skip();
            match self.peek() {
                b'*' => {
                    self.pos += 1;
                    v *= self.atom()?;
                }
                b'/' => {
                    self.pos += 1;
                    let d = self.atom()?;
                    v = if d != 0.0 { v / d } else { 0.0 };
                }
                b'%' => {
                    self.pos += 1;
                    let d = self.atom()?;
                    v = if d != 0.0 { lua_mod(v, d) } else { 0.0 };
                }
                _ => return Ok(v),
            }
        }
    }

    fn expr(&mut self) -> Result<f64, MathErr> {
        let mut v = self.term()?;
        loop {
            self.skip();
            match self.peek() {
                b'+' => {
                    self.pos += 1;
                    v += self.term()?;
                }
                b'-' => {
                    self.pos += 1;
                    v -= self.term()?;
                }
                _ => return Ok(v),
            }
        }
    }
}

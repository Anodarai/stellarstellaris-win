//! Scope chains (`owner`, `root.owner.capital_scope`, `event_target:x`, `last_created_leader`):
//! `eval.resolve`, with `LINKS` read at call time; the iterators' lists (`list_of`, `LISTS`,
//! `AMOUNTS`, `in_list`).

use std::rc::Rc;

use mlua::{String as LStr, Table, Value};

use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Handler;
use crate::script::scope::Scope;
use crate::script::tree::{Block, Lh};

/// One part of a chain, as `eval.resolve` reads it.
pub enum Part {
    /// event_target:<name> / scope:<name>
    Target { lp: Rc<str>, name: Rc<str> },
    /// last_created_<what>
    Created { lp: Rc<str>, what: Rc<str>, lp_s: Rc<str> },
    /// a link (a miss when there is none after the first part; not a chain in first place)
    Link { lp: Rc<str>, lp_s: Rc<str> },
}

pub struct Chain {
    pub parts: Vec<Part>,
}

impl Chain {
    pub fn parse(text: &str) -> R<Chain> {
        let mut parts = Vec::new();
        for part in text.split('.').filter(|p| !p.is_empty()) {
            let p = part.strip_suffix('?').unwrap_or(part);
            let lp_s = p.to_ascii_lowercase();
            let lp: Rc<str> = Rc::from(lp_s.as_str());
            if lp_s.starts_with("event_target:") || lp_s.starts_with("scope:") {
                let name = &p[p.find(':').unwrap() + 1..];
                parts.push(Part::Target { lp, name: Rc::from(name) });
            } else if let Some(what) = lp_s.strip_prefix("last_created_") {
                parts.push(Part::Created { lp, what: Rc::from(what), lp_s: Rc::from(lp_s.as_str()) });
            } else {
                parts.push(Part::Link { lp, lp_s: Rc::from(lp_s.as_str()) });
            }
        }
        Ok(Chain { parts })
    }
}

/// A country id as the save writes it (4294967295: none)
pub fn country(sx: &Sx, o: &Value) -> R<Option<Scope>> {
    match crate::script::core::tonumber(o) {
        Some(n) if n != 4294967295.0 => Ok(Some(sx.sc("country", &Value::Number(n))?)),
        _ => Ok(None),
    }
}

impl Sx {
    pub fn chain(&self, text: &str) -> R<Rc<Chain>> {
        if let Some(c) = self.cache.borrow().chains.get(text) {
            return Ok(c.clone());
        }
        let c = Rc::new(Chain::parse(text)?);
        let mut cache = self.cache.borrow_mut();
        if cache.chains.len() > 100_000 {
            cache.chains.clear();
        }
        cache.chains.insert(text.to_string(), c.clone());
        Ok(c)
    }

    /// eval.resolve(text, ctx, e) -> found (a scope reference), the scope
    pub fn resolve(&self, text: &str, ctx: &Ctx, e: Option<&Lh>) -> R<(bool, Option<Scope>)> {
        let chain = self.chain(text)?;
        let mut cur = self.this(ctx)?;
        let mut first = true;
        for part in &chain.parts {
            let lp = match part {
                Part::Target { lp, .. } | Part::Created { lp, .. } | Part::Link { lp, .. } => lp,
            };
            let link: Value = self.links.raw_get(&**lp)?;
            let nxt = if truthy(&link) {
                self.call_link(&link, cur.as_ref(), ctx)?
            } else {
                match part {
                    Part::Target { name, .. } => {
                        let targets: Value = self.field(ctx, F::Targets)?;
                        let mut v = match &targets {
                            Value::Table(t) => t.raw_get::<Value>(&**name)?,
                            _ => return err("attempt to index field 'targets' (a nil value)"),
                        };
                        if !truthy(&v) {
                            let g: Table = self.state.raw_get(&self.s.global_targets)?;
                            v = g.raw_get(&**name)?;
                        }
                        self.scope_of(&v)?
                    }
                    Part::Created { what, lp_s, .. } => {
                        let k: Value = self.created_kind.raw_get(&**what)?;
                        let created: Value = self.field(ctx, F::Created)?;
                        let h: Value = match &created {
                            Value::Table(t) => t.raw_get(&**what)?,
                            _ => return err("attempt to index field 'created' (a nil value)"),
                        };
                        let Value::String(k) = k else {
                            self.miss("scope link", lp_s, ctx, e)?;
                            return Ok((true, None));
                        };
                        if truthy(&h) {
                            self.sync()?;
                            let id = self.e_call("resolve", h)?;
                            if truthy(&id) {
                                Some(self.sc(&k.to_string_lossy(), &id)?)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    Part::Link { lp_s, .. } => {
                        if first {
                            return Ok((false, None));
                        }
                        self.miss("scope link", lp_s, ctx, e)?;
                        return Ok((true, None));
                    }
                }
            };
            first = false;
            match nxt {
                None => return Ok((true, None)),
                Some(s) => cur = Some(s),
            }
        }
        if first {
            return Ok((false, None));
        }
        Ok((true, cur))
    }

    /// A LINKS entry called: its Rust version when it is the shim, else the Lua one.
    pub fn call_link(&self, link: &Value, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
        if let Value::Function(f) = link {
            let h = self.shims.borrow().get(&(f.to_pointer() as usize)).cloned();
            if let Some(Handler::Link(h)) = h {
                self.counts.rust_handlers.set(self.counts.rust_handlers.get() + 1);
                return h(self, cur, ctx);
            }
            self.counts.lua_handlers.set(self.counts.lua_handlers.get() + 1);
            let c = self.twin(ctx)?;
            let r: Value = f.call((self.scope_value(&cur.cloned()), c))?;
            return self.scope_of(&r);
        }
        err(format!("attempt to call a {} value (a link)", link.type_name()))
    }

    /// A LISTS entry called.
    pub fn call_list(&self, f: &Value, sc: Option<&Scope>, ctx: &Ctx) -> R<Vec<Scope>> {
        if let Value::Function(f) = f {
            let h = self.shims.borrow().get(&(f.to_pointer() as usize)).cloned();
            if let Some(Handler::List(h)) = h {
                self.counts.rust_handlers.set(self.counts.rust_handlers.get() + 1);
                return h(self, sc, ctx);
            }
            self.counts.lua_handlers.set(self.counts.lua_handlers.get() + 1);
            let c = self.twin(ctx)?;
            let r: Value = f.call((self.scope_value(&sc.cloned()), c))?;
            return self.scope_list(&r);
        }
        err(format!("attempt to call a {} value (a list)", f.type_name()))
    }

    /// A Lua list of scopes (ipairs: up to the first nil).
    pub fn scope_list(&self, v: &Value) -> R<Vec<Scope>> {
        let Value::Table(t) = v else {
            return err(format!("bad argument #1 to 'ipairs' (table expected, got {})", v.type_name()));
        };
        let mut out = Vec::new();
        let mut i = 1;
        loop {
            let x: Value = t.raw_get(i)?;
            if x.is_nil() {
                break;
            }
            match self.scope_of(&x)? {
                Some(s) => out.push(s),
                None => break,
            }
            i += 1;
        }
        Ok(out)
    }

    /// eval.lua's map_scopes(kind, ids): a Lua list of ids made scopes
    pub fn map_scopes(&self, kind: &str, ids: &Value) -> R<Vec<Scope>> {
        let Value::Table(t) = ids else {
            return err(format!("bad argument #1 to 'ipairs' (table expected, got {})", ids.type_name()));
        };
        let mut out = Vec::new();
        let mut i = 1;
        loop {
            let id: Value = t.raw_get(i)?;
            if id.is_nil() {
                break;
            }
            out.push(self.sc(kind, &id)?);
            i += 1;
        }
        Ok(out)
    }

    /// list_of(name, block, ctx, e): the items of an iterator's list, None when there is no such
    /// list
    pub fn list_of(&self, name: &str, block: &Block, ctx: &Ctx) -> R<Option<Vec<Scope>>> {
        let lua = self.lua()?;
        let mut name_l = lua.create_string(name)?;
        let am: Value = self.amounts.raw_get(&name_l)?;
        if let Value::Table(a) = am {
            name_l = match a.raw_get::<Value>(&self.s.list)? {
                Value::String(s) => s,
                other => return err(format!("an amount's list is a {}", other.type_name())),
            };
        }
        if name_l.as_bytes() == b"in_list" {
            let mut lname: Option<LStr> = None;
            for x in &block.stmts {
                if &*x.lk == "list" {
                    lname = match &x.value {
                        crate::script::tree::Val::Text(t) => Some(lua.create_string(t.s.as_bytes())?),
                        _ => None,
                    };
                }
            }
            let lists: Value = self.field(ctx, F::Lists)?;
            let Value::Table(lists) = lists else {
                return err("attempt to index field 'lists' (a nil value)");
            };
            let key = match lname {
                Some(s) => s,
                None => lua.create_string("")?,
            };
            let l: Value = lists.raw_get(key)?;
            if !truthy(&l) {
                return Ok(Some(Vec::new()));
            }
            return Ok(Some(self.scope_list(&l)?));
        }
        let f: Value = self.lists.raw_get(&name_l)?;
        if !truthy(&f) {
            return Ok(None);
        }
        let this = self.this(ctx)?;
        Ok(Some(self.call_list(&f, this.as_ref(), ctx)?))
    }

    /// The weight of an item of a *_amount iterator (AMOUNTS[lname].weight(s))
    pub fn amount_weight(&self, amount: &Table, s: &Scope) -> R<f64> {
        let w: mlua::Function = amount.raw_get(&self.s.weight)?;
        let v: Value = w.call(self.scope_value(&Some(s.clone())))?;
        crate::script::core::num(&v)
    }
}

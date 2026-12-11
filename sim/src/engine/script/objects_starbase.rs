//! `engine.script.objects_starbase` in Rust: the engine side of the starbase package's effects
//! (simscript/handlers/starbase.lua queues them): starbase modules, buildings, components and
//! size; megastructures (removal, upgrades, overclocks, halts, links, bypass creation), bypasses
//! (gateways, locks), hyperlanes, asteroid belts, star classes, ambient objects, sectors, psionic
//! auras, the AI's starbase design overrides, closed borders. Each applier writes the world in the
//! save's own form (the 2210.01.01 save's: [V] where the save shows the field, [I] where the field
//! is inferred from the documentation).
//!
//! The effects' own values (`t.item`, `t.value`, ...) are handed to the world's writers as the Lua
//! values they are.

use std::collections::HashSet;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{unq, Lw, C, R, V};
use super::objects::{idn, need_num, rf, truthy, tv, Ob, NO_ID};

/// `t[key]` as the Lua value
fn tr(t: &Table, key: &str) -> R<Value> {
    t.get(key)
}

/// `world.<name>(...)` with the Lua values as they are
fn wraw(c: &C, name: &str, args: impl mlua::IntoLuaMulti) -> R<MultiValue> {
    c.w.get::<Function>(name)?.call(args)
}

fn first(m: MultiValue) -> Value {
    m.into_iter().next().unwrap_or(Value::Nil)
}

/// `tostring(v)`
fn tostring(c: &C, v: Value) -> R<String> {
    let f: Function = c.lua.globals().get("tostring")?;
    let s: mlua::String = f.call(v)?;
    Ok(s.to_string_lossy().to_string())
}

/// `tonumber(v)` as a value (nil when not a number)
fn tn(v: &V) -> V {
    v.num().map_or(V::Nil, V::Num)
}

/// `id ~= nil and world.object(kind, id) or nil`
fn obj(c: &C, kind: &str, id: &V) -> R<V> {
    c.obj_of(kind, idn(id))
}

/// `require("engine.diplomacy").today() or 0`
fn today(c: &C) -> R<f64> {
    let d = c.require("engine.diplomacy")?;
    let v: Value = d.get::<Function>("today")?.call(())?;
    Ok(c.v(v).num().unwrap_or(0.0))
}

/// `"%d.%02d.%02d"` of a day count
fn date_text(day: f64) -> String {
    let m = super::scope_random::lua_mod;
    let y = (day / 360.0).floor();
    let mo = (m(day, 360.0) / 30.0).floor() + 1.0;
    let d = m(day, 30.0) + 1.0;
    format!("{}.{:02}.{:02}", y as i64, mo as i64, d as i64)
}

/// `key = "text"`: a quoted string
fn set_quoted(c: &C, o: &V, key: &str, text: Value) -> R<()> {
    wraw(c, "set", (c.lv(o)?, key, text, true))?;
    Ok(())
}

/// `world.token_entry(o, key)`'s entry and then `world.entry(o, key)`'s when it holds a block,
/// taken out, through the world's own functions (a store handle has no `token_entry`: nil, so a
/// token stays)
fn remove_field(c: &C, o: &V, key: &str) -> R<()> {
    let ol = c.lv(o)?;
    let e = first(c.w.get::<Function>("token_entry")?.call((ol.clone(), key))?);
    if truthy(&e) {
        wraw(c, "remove_entry", (ol.clone(), e))?;
    }
    if let Value::Function(entry) = c.w.get::<Value>("entry")? {
        let b = first(entry.call((ol.clone(), key))?);
        if let Value::Table(bt) = &b {
            if let Value::Table(v) = bt.get::<Value>("value")? {
                if matches!(v.get::<Value>("text")?, Value::Nil) {
                    wraw(c, "remove_entry", (ol, b))?;
                }
            }
        }
    }
    Ok(())
}

/// the text a value has in a list (`tostring(v)`)
fn text_of(c: &C, v: &V) -> R<String> {
    match v {
        V::Str(s) => Ok(s.to_string()),
        V::Num(n) => Ok(crate::world::lua_tostring(*n)),
        other => tostring(c, c.lv(other)?),
    }
}

/// the positions of a list block's bare values whose text is `v`'s
fn list_positions(c: &C, l: &V, v: &str) -> R<Vec<usize>> {
    let mut out = Vec::new();
    for e in c.entries(l)? {
        if e.key.is_none() {
            if let Some(t) = &e.text {
                if unq(t) == v {
                    out.push(e.pos);
                }
            }
        }
    }
    Ok(out)
}

struct Sb {
    ob: Rc<Ob>,
    /// `function(b, i) return b[i] end`: an entry as the Lua sees it
    index: Function,
}

impl Sb {
    /// a list block's values: add one (once)
    fn list_add(&self, c: &C, o: &V, key: &str, v: &V, quoted: bool) -> R<bool> {
        let l = self.ob.list_of(c, o, key)?;
        let text = text_of(c, v)?;
        if !list_positions(c, &l, &text)?.is_empty() {
            return Ok(false);
        }
        if quoted {
            wraw(c, "append_value", (c.lv(&l)?, c.lv(v)?, true))?;
        } else {
            c.append_value(&l, v)?;
        }
        Ok(true)
    }

    /// a list block's values: take one out
    fn list_del(&self, c: &C, o: &V, key: &str, v: &V) -> R<bool> {
        let l = if o.truthy() { c.field(o, key)? } else { V::Nil };
        if !l.is_block() {
            return Ok(false);
        }
        let n = c.len(&l)?;
        let text = text_of(c, v)?;
        let mut pos = list_positions(c, &l, &text)?;
        pos.reverse();
        for p in pos {
            c.remove_entry(&l, p)?;
        }
        Ok(c.len(&l)? < n)
    }

    fn set_list(&self, c: &C, o: &V, key: &str, values: &[String]) -> R<()> {
        let l = self.ob.list_of(c, o, key)?;
        let entries = c.text_list(values)?;
        c.wcall("replace", (c.lv(&l)?, c.lv(&entries)?))?;
        Ok(())
    }

    fn system_of_coord(&self, c: &C, o: &V) -> R<Option<f64>> {
        let co = if o.truthy() { c.field(o, "coordinate")? } else { V::Nil };
        Ok(if co.is_block() { rf(&c.field(&co, "origin")?) } else { None })
    }

    fn rt(&self, c: &C) -> R<Table> {
        c.require("engine.script.runtime")
    }

    fn define(&self, c: &C, group: &str, key: &str, d: f64) -> R<Value> {
        self.rt(c)?.get::<Function>("define")?.call((group, key, d))
    }

    // --- systems ---------------------------------------------------------------------------------

    fn lanes(&self, c: &C, sid: &V) -> R<V> {
        let s = obj(c, "galactic_object", sid)?;
        if !s.truthy() {
            return Ok(V::Nil);
        }
        self.ob.list_of(c, &s, "hyperlane")
    }

    /// the lane of `sid` to `to`: (the lanes, its position)
    fn lane_to(&self, c: &C, sid: &V, to: &V) -> R<Option<(V, usize)>> {
        let l = self.lanes(c, sid)?;
        if !l.is_block() {
            return Ok(None);
        }
        for e in c.entries(&l)? {
            if e.bare_block() && tn(&c.field(&e.value, "to")?).lua_eq(to) {
                return Ok(Some((l, e.pos)));
            }
        }
        Ok(None)
    }

    fn xy(&self, c: &C, o: &V) -> R<(f64, f64)> {
        let co = if o.truthy() { c.field(o, "coordinate")? } else { V::Nil };
        let x = if co.truthy() { c.field(&co, "x")?.num() } else { None };
        let y = if co.truthy() { c.field(&co, "y")?.num() } else { None };
        Ok((x.unwrap_or(0.0), y.unwrap_or(0.0)))
    }

    // --- megastructures and bypasses ---------------------------------------------------------------

    fn remove_bypass(&self, c: &C, bid: f64) -> R<()> {
        let b = c.obj("bypasses", bid)?;
        if !b.truthy() {
            return Ok(());
        }
        let bv = V::Num(bid);
        for other in c.all("bypasses")? {
            let o = c.obj("bypasses", other)?;
            if o.truthy() && other != bid {
                self.list_del(c, &o, "connections", &bv)?;
                self.list_del(c, &o, "active_connections", &bv)?;
                if rf(&c.field(&o, "linked_to")?) == Some(bid) {
                    remove_field(c, &o, "linked_to")?;
                }
            }
        }
        for sid in c.all("galactic_object")? {
            let s = c.obj("galactic_object", sid)?;
            self.list_del(c, &s, "bypasses", &bv)?;
        }
        c.wcall("remove", ("bypasses", bid))?;
        Ok(())
    }

    /// the active gateways' `active_connections`: the active ones among their connections
    fn refresh_gateways(&self, c: &C) -> R<()> {
        for bid in c.all("bypasses")? {
            let b = c.obj("bypasses", bid)?;
            if b.truthy() && !c.field(&b, "connections")?.is_nil() && !c.field(&b, "linked_to")?.truthy() {
                let mut act = Vec::new();
                if c.field(&b, "active")?.eq_str("yes") {
                    for v in c.list(&c.field(&b, "connections")?)? {
                        let o = c.obj_of("bypasses", crate::world::lua_tonumber(v.as_bytes()))?;
                        if o.truthy() && c.field(&o, "active")?.eq_str("yes") {
                            act.push(v.to_string());
                        }
                    }
                }
                if !act.is_empty() || !c.field(&b, "active_connections")?.is_nil() {
                    self.set_list(c, &b, "active_connections", &act)?;
                }
            }
        }
        Ok(())
    }

    // --- psionic auras -----------------------------------------------------------------------------

    fn aura_holder(&self, c: &C) -> R<V> {
        let tree = c.wget("tree")?;
        if tree.is_block() {
            for e in c.entries(&tree)? {
                if e.key_is("psionic_auras") && e.text.is_none() {
                    let inner = c.field(&e.value, "psionic_auras")?;
                    if inner.is_block() {
                        return Ok(inner);
                    }
                    return c.child(&e.value, "psionic_auras");
                }
            }
        }
        if !tree.truthy() {
            return Ok(V::Nil);
        }
        let outer = c.lua.create_table()?;
        c.push_raw(&tree, Value::Table(entry_of(c, "psionic_auras", outer.clone())?))?;
        let meta: Table = c.w.get("meta")?;
        meta.set("psionic_auras", outer.clone())?;
        c.child(&V::T(outer), "psionic_auras")
    }

    /// (the aura of a system, its position), the holder
    fn aura_at(&self, c: &C, sid: &V) -> R<(Option<(V, usize)>, V)> {
        let h = self.aura_holder(c)?;
        if h.is_block() {
            for e in c.entries(&h)? {
                if e.bare_block() && tn(&c.field(&e.value, "system")?).lua_eq(sid) {
                    return Ok((Some((e.value, e.pos)), h));
                }
            }
        }
        Ok((None, h))
    }

    // --- systems made or moved by script -----------------------------------------------------------

    fn nearest_system(&self, c: &C, sid: &V, x: f64, y: f64) -> R<Option<f64>> {
        let mut best: Option<(f64, f64)> = None;
        for other in c.all("galactic_object")? {
            if V::Num(other).lua_eq(sid) {
                continue;
            }
            let o = c.obj("galactic_object", other)?;
            let oc = if o.truthy() { c.field(&o, "coordinate")? } else { V::Nil };
            if oc.is_block() {
                let dx = c.field(&oc, "x")?.num().unwrap_or(0.0) - x;
                let dy = c.field(&oc, "y")?.num().unwrap_or(0.0) - y;
                let d = dx * dx + dy * dy;
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((other, d));
                }
            }
        }
        Ok(best.map(|(o, _)| o))
    }

    fn relink(&self, c: &C, sid: &V, x: f64, y: f64) -> R<()> {
        let s = obj(c, "galactic_object", sid)?;
        let hl = if s.truthy() { c.field(&s, "hyperlane")? } else { V::Nil };
        for h in c.blocks(&hl)? {
            if let Some(to) = c.field(&h, "to")?.num() {
                let a = c.lua.create_table()?;
                a.set("from", c.lv(sid)?)?;
                a.set("to", to)?;
                self.ob.effect(c, "remove_hyperlane", a)?;
            }
        }
        if let Some(n) = self.nearest_system(c, sid, x, y)? {
            let a = c.lua.create_table()?;
            a.set("from", c.lv(sid)?)?;
            a.set("to", n)?;
            self.ob.effect(c, "add_hyperlane", a)?;
        }
        Ok(())
    }

    // --- debris --------------------------------------------------------------------------------------

    fn design_components(&self, c: &C, did: Option<f64>) -> R<Vec<V>> {
        let d = c.obj_of("ship_design", did)?;
        let mut out = Vec::new();
        if !d.truthy() {
            return Ok(out);
        }
        for sec in c.fields(&d, "section")? {
            if sec.is_block() {
                for comp in c.fields(&sec, "component")? {
                    if comp.is_block() {
                        let tpl = c.field(&comp, "template")?.unq();
                        if tpl.truthy() {
                            out.push(tpl);
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

/// `{ key = { text = key }, op = "=", value = v }`
fn entry_of(c: &C, key: &str, v: Table) -> R<Table> {
    let e = c.lua.create_table()?;
    let k = c.lua.create_table()?;
    k.set("text", key)?;
    e.set("key", k)?;
    e.set("op", "=")?;
    e.set("value", v)?;
    Ok(e)
}

/// The Lua module (`engine.script.objects_starbase`): `aura_holder` and the appliers.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let index: Function = lua.load("return function(b, i) return b[i] end").set_name("engine.script.objects_starbase index").eval()?;
    let sb = Rc::new(Sb { ob: ob.clone(), index });
    let m = lua.create_table()?;
    ob.m.set("starbase", m.clone())?;
    {
        let s = sb.clone();
        m.set(
            "aura_holder",
            lua.create_function(move |lua, _: MultiValue| {
                let c = s.ob.cx(lua)?;
                c.lv(&s.aura_holder(&c)?)
            })?,
        )?;
    }
    macro_rules! reg {
        ($name:literal, |$s:ident, $ob:ident, $c:ident, $t:ident| $body:block) => {{
            let $s = sb.clone();
            ob.register(lua, $name, move |$ob, $c, $t| {
                let _ = &$s;
                $body
            })?;
        }};
    }

    // --- starbases: `modules = { 0 = shipyard 1 = ... }`, `buildings = { 0 = crew_quarters }`
    // keyed by slot (the script's slot is 1-indexed: the save's key is slot - 1 [V: vanilla's slot
    // = 1 places the first]), `level = "starbase_level_starport"` [V]; standalone components [I]

    // set_starbase_module / set_starbase_building = { slot item }
    reg!("set_starbase_item", |s, ob, c, t| {
        let kind = text_of(c, &tv(c, &t, "kind")?)?;
        let kname = format!("set_starbase_{kind}");
        let st = obj(c, "starbase", &tv(c, &t, "id")?)?;
        if !st.truthy() {
            return ob.skipped(&kname, "no starbase");
        }
        let Some(slot) = tv(c, &t, "slot")?.num().filter(|s| *s >= 1.0) else {
            return ob.skipped(&kname, "no slot");
        };
        let folder = if kind == "module" { "common/starbase_modules" } else { "common/starbase_buildings" };
        if !ob.def(c, folder, &tv(c, &t, "item")?)?.truthy() {
            return ob.skipped(&kname, &format!("unknown {kind}"));
        }
        let b = s.ob.list_of(c, &st, if kind == "module" { "modules" } else { "buildings" })?;
        let key = crate::world::lua_tostring(slot - 1.0);
        let item = c.v(tr(&t, "item")?);
        for e in c.entries(&b)? {
            if e.key_is(&key) {
                c.set_entry(&b, e.pos, &item)?;
                return ob.applied(&kname, Value::Nil);
            }
        }
        c.append(&b, &key, &item)?;
        ob.applied(&kname, Value::Nil)
    });
    // remove_starbase_module / _building = { slot (default all) item (optional; all: any) }; the
    // random removal picks its slots here (the game's generator [I])
    reg!("remove_starbase_item", |s, ob, c, t| {
        let kind = text_of(c, &tv(c, &t, "kind")?)?;
        let kname = format!("remove_starbase_{kind}");
        let st = obj(c, "starbase", &tv(c, &t, "id")?)?;
        if !st.truthy() {
            return ob.skipped(&kname, "no starbase");
        }
        let b = s.ob.list_of(c, &st, if kind == "module" { "modules" } else { "buildings" })?;
        let tslot = tv(c, &t, "slot")?;
        let titem = tv(c, &t, "item")?;
        let bl = c.lv(&b)?;
        let mut matched: Vec<(usize, Value)> = Vec::new();
        for e in c.entries(&b)? {
            let (Some(k), Some(text)) = (&e.key, &e.text) else { continue };
            let slot = need_num(&V::Str(k.clone()), "key")? + 1.0;
            let item = V::s(unq(text));
            let mut ok = tslot.is_nil() || tslot.lua_eq(&V::Num(slot));
            if titem.truthy() && !titem.eq_str("all") && !titem.lua_eq(&item) {
                ok = false;
            }
            if ok {
                matched.push((e.pos, s.index.call((bl.clone(), e.pos))?));
            }
        }
        if tv(c, &t, "random")?.truthy() {
            let count = tv(c, &t, "count")?;
            let count = if count.truthy() { need_num(&count, "count")? } else { 1.0 };
            let n = count.min(matched.len() as f64);
            let mut picked = Vec::new();
            let mut k = 1.0;
            while k <= n {
                let r = ob.draw(c)?;
                let len = matched.len();
                let i = (r * len as f64).floor() + 1.0;
                let at = if i < len as f64 { i as usize } else { len };
                picked.push(matched.remove(at - 1));
                k += 1.0;
            }
            matched = picked;
        }
        if matched.is_empty() {
            return ob.skipped(&kname, "nothing to remove");
        }
        // (the entries as the Lua held them, `b[i]` when matched: a store view keeps the position
        // it had then)
        for (_, e) in matched {
            wraw(c, "remove_entry", (bl.clone(), e))?;
        }
        ob.applied(&kname, Value::Nil)
    });
    // add_starbase_component / remove_starbase_component = { component }: `components = { "KEY" }`
    // [I]
    reg!("starbase_component", |s, ob, c, t| {
        let st = obj(c, "starbase", &tv(c, &t, "id")?)?;
        if !st.truthy() {
            return ob.skipped("starbase_component", "no starbase");
        }
        let comp = tv(c, &t, "component")?;
        if tv(c, &t, "add")?.truthy() {
            s.list_add(c, &st, "components", &comp, true)?;
            return ob.applied("starbase_component", Value::Nil);
        }
        if !s.list_del(c, &st, "components", &comp)? {
            return ob.skipped("starbase_component", "not there");
        }
        ob.applied("starbase_component", Value::Nil)
    });
    // set_starbase_size = <ship size>: the level whose ship_size it is (common/starbase_levels)
    reg!("set_starbase_size", |s, ob, c, t| {
        let st = obj(c, "starbase", &tv(c, &t, "id")?)?;
        if !st.truthy() {
            return ob.skipped("set_starbase_size", "no starbase");
        }
        let size = tv(c, &t, "size")?;
        for (name, d) in c.def_folder("common/starbase_levels")? {
            let b = c.get(&d, "block")?;
            if c.dfield(&b, "ship_size")?.unq().lua_eq(&size) {
                set_quoted(c, &st, "level", c.str(&name)?)?;
                return ob.applied("set_starbase_size", Value::Nil);
            }
        }
        ob.skipped("set_starbase_size", "no level of that size")
    });

    // --- countries: the AI's starbase design overrides (`ai_starbase_weapon_preference_override`,
    // `ai_starbase_armor_ratio_override`, `ai_starbase_shields_ratio_override` [V]), the bypasses
    // seen (`seen_bypass_types = { "gateway" }` [V], `seen_bypasses` [I]), closed borders (the
    // relation's `closed_borders = yes` [V: ERelationFlags bit 15])

    reg!("ai_starbase_override", |s, ob, c, t| {
        let co = obj(c, "country", &tv(c, &t, "id")?)?;
        if !co.truthy() {
            return ob.skipped("ai_starbase_override", "no country");
        }
        let key = format!("ai_starbase_{}_override", text_of(c, &tv(c, &t, "what")?)?);
        let value = tr(&t, "value")?;
        if matches!(value, Value::Nil) {
            remove_field(c, &co, &key)?;
        } else if tv(c, &t, "quoted")?.truthy() {
            set_quoted(c, &co, &key, value)?;
        } else {
            wraw(c, "set", (c.lv(&co)?, key.as_str(), value))?;
        }
        ob.applied("ai_starbase_override", Value::Nil)
    });
    reg!("add_seen_bypass", |s, ob, c, t| {
        let co = obj(c, "country", &tv(c, &t, "id")?)?;
        if !co.truthy() {
            return ob.skipped("add_seen_bypass", "no country");
        }
        let bt = tv(c, &t, "bypass_type")?;
        if bt.truthy() {
            s.list_add(c, &co, "seen_bypass_types", &bt, true)?;
        } else {
            let bypass = tv(c, &t, "bypass")?;
            if !obj(c, "bypasses", &bypass)?.truthy() {
                return ob.skipped("add_seen_bypass", "no bypass");
            }
            s.list_add(c, &co, "seen_bypasses", &bypass, false)?;
        }
        ob.applied("add_seen_bypass", Value::Nil)
    });
    reg!("set_closed_borders", |s, ob, c, t| {
        let d = c.require("engine.diplomacy")?;
        let rel: Value = first(d.get::<Function>("relation")?.call((tr(&t, "id")?, tr(&t, "who")?))?);
        if !truthy(&rel) {
            return ob.skipped("set_closed_borders", "no relation");
        }
        let relv = c.v(rel);
        if tv(c, &t, "status")?.truthy() {
            c.set(&relv, "closed_borders", &V::s("yes"))?;
        } else {
            remove_field(c, &relv, "closed_borders")?;
        }
        let forced = tv(c, &t, "forced")?;
        if forced.truthy() {
            let until = today(c)? + need_num(&forced, "forced")? * 360.0;
            c.set(&relv, "closed_borders_forced_until", &V::Num(until))?;
        }
        ob.applied("set_closed_borders", Value::Nil)
    });

    // --- systems: hyperlanes (`hyperlane = { { to length } }`, both systems', the length the
    // distance rounded [V: the save's whole lengths]), asteroid belts (`asteroid_belts = { { type
    // inner_radius } }` [V]), the star class (`star_class`, the primary star's `planet_class`: the
    // class's `planet = { key }` [V: common/star_classes])

    reg!("add_hyperlane", |s, ob, c, t| {
        let from = tv(c, &t, "from")?;
        let to = tv(c, &t, "to")?;
        let a = obj(c, "galactic_object", &from)?;
        let b = obj(c, "galactic_object", &to)?;
        if !a.truthy() || !b.truthy() || from.lua_eq(&to) {
            return ob.skipped("add_hyperlane", "no systems");
        }
        if s.lane_to(c, &from, &to)?.is_some() {
            return ob.skipped("add_hyperlane", "already linked");
        }
        let (ax, ay) = s.xy(c, &a)?;
        let (bx, by) = s.xy(c, &b)?;
        let (dx, dy) = (ax - bx, ay - by);
        let len = ((dx * dx + dy * dy).sqrt() + 0.5).floor();
        for (p1, p2) in [(&from, &to), (&to, &from)] {
            let h = c.new_block()?;
            c.append(&h, "to", p2)?;
            c.append(&h, "length", &V::Num(len))?;
            c.push(&s.lanes(c, p1)?, &h)?;
        }
        ob.applied("add_hyperlane", Value::Nil)
    });
    reg!("remove_hyperlane", |s, ob, c, t| {
        let from = tv(c, &t, "from")?;
        let to = tv(c, &t, "to")?;
        let mut done = false;
        for (p1, p2) in [(&from, &to), (&to, &from)] {
            if let Some((l, pos)) = s.lane_to(c, p1, p2)? {
                c.remove_entry(&l, pos)?;
                done = true;
            }
        }
        if !done {
            return ob.skipped("remove_hyperlane", "no hyperlane");
        }
        ob.applied("remove_hyperlane", Value::Nil)
    });
    // add_asteroid_belt / set_asteroid_belt = { radius type }: add one; set: the one at that radius
    // replaced (added when there is none [I])
    reg!("asteroid_belt", |s, ob, c, t| {
        let sys = obj(c, "galactic_object", &tv(c, &t, "id")?)?;
        if !sys.truthy() {
            return ob.skipped("asteroid_belt", "no system");
        }
        let belt = tv(c, &t, "belt")?;
        if !ob.def(c, "common/asteroid_belts", &belt)?.truthy() {
            return ob.skipped("asteroid_belt", "unknown type");
        }
        let belts = s.ob.list_of(c, &sys, "asteroid_belts")?;
        let radius = tv(c, &t, "radius")?;
        if tv(c, &t, "set")?.truthy() {
            for b in c.blocks(&belts)? {
                if tn(&c.field(&b, "inner_radius")?).lua_eq(&radius) {
                    set_quoted(c, &b, "type", tr(&t, "belt")?)?;
                    return ob.applied("asteroid_belt", Value::Nil);
                }
            }
        }
        let b = c.new_block()?;
        wraw(c, "append", (c.lv(&b)?, "type", tr(&t, "belt")?, true))?;
        wraw(c, "append", (c.lv(&b)?, "inner_radius", tr(&t, "radius")?))?;
        c.push(&belts, &b)?;
        ob.applied("asteroid_belt", Value::Nil)
    });
    reg!("set_star_class", |s, ob, c, t| {
        let idv = tv(c, &t, "id")?;
        let sys = obj(c, "galactic_object", &idv)?;
        let class = tv(c, &t, "class")?;
        let d = ob.def(c, "common/star_classes", &class)?;
        if !sys.truthy() || !d.truthy() {
            return ob.skipped("set_star_class", if sys.truthy() { "unknown class" } else { "no system" });
        }
        set_quoted(c, &sys, "star_class", tr(&t, "class")?)?;
        let pb = c.dfield(&d, "planet")?;
        let pc = if pb.is_block() { c.dfield(&pb, "key")?.unq() } else { V::Nil };
        let star: Value = s.rt(c)?.get::<Function>("star_planet")?.call(c.lv(&idv)?)?;
        let star = c.v(star);
        let p = if star.truthy() { obj(c, "planet", &star)? } else { V::Nil };
        if p.truthy() && pc.truthy() {
            set_quoted(c, &p, "planet_class", c.lv(&pc)?)?;
        }
        ob.applied("set_star_class", Value::Nil)
    });

    // --- megastructures and bypasses: a megastructure's `bypass`; a bypass's `owner = { type = 6
    // (a megastructure) | 7 (a natural wormhole) id }`, `active`, `connections`,
    // `active_connections`, `linked_to`, `lock_country`, `lock_remaining_days`, `is_manual_lock`
    // [V]; the systems' `megastructures`, `bypasses`, `ambient_object` lists [V]

    // delete_megastructure / remove_megastructure = <target>: gone, with its bypass
    reg!("remove_megastructure", |s, ob, c, t| {
        let idv = tv(c, &t, "id")?;
        let mg = obj(c, "megastructures", &idv)?;
        if !mg.truthy() {
            return ob.skipped("remove_megastructure", "no megastructure");
        }
        if let Some(bid) = rf(&c.field(&mg, "bypass")?) {
            s.remove_bypass(c, bid)?;
        }
        if let Some(sid) = s.system_of_coord(c, &mg)? {
            let g = c.obj("galactic_object", sid)?;
            s.list_del(c, &g, "megastructures", &idv)?;
        }
        c.wcall("remove", ("megastructures", c.lv(&idv)?))?;
        ob.applied("remove_megastructure", Value::Nil)
    });
    // destroy_ambient_object = <target>
    reg!("destroy_ambient_object", |s, ob, c, t| {
        let idv = tv(c, &t, "id")?;
        let a = obj(c, "ambient_object", &idv)?;
        if !a.truthy() {
            return ob.skipped("destroy_ambient_object", "no ambient object");
        }
        if let Some(sid) = s.system_of_coord(c, &a)? {
            let g = c.obj("galactic_object", sid)?;
            s.list_del(c, &g, "ambient_object", &idv)?;
        }
        c.wcall("remove", ("ambient_object", c.lv(&idv)?))?;
        ob.applied("destroy_ambient_object", Value::Nil)
    });
    // activate_gateway = <megastructure>: its bypass active, the gateway network's connections made
    reg!("activate_gateway", |s, ob, c, t| {
        let mg = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        let bid = if mg.truthy() { rf(&c.field(&mg, "bypass")?) } else { None };
        let b = c.obj_of("bypasses", bid)?;
        if !b.truthy() {
            return ob.skipped("activate_gateway", "no bypass");
        }
        c.set(&b, "active", &V::s("yes"))?;
        s.refresh_gateways(c)?;
        ob.applied("activate_gateway", Value::Nil)
    });
    // link_to = <megastructure>: the two megastructures' bypasses linked both ways
    reg!("link_to", |s, ob, c, t| {
        let ma = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        let mb = obj(c, "megastructures", &tv(c, &t, "target")?)?;
        let a = if ma.truthy() { rf(&c.field(&ma, "bypass")?) } else { None };
        let b = if mb.truthy() { rf(&c.field(&mb, "bypass")?) } else { None };
        let ab = c.obj_of("bypasses", a)?;
        let bb = c.obj_of("bypasses", b)?;
        if !ab.truthy() || !bb.truthy() || a == b {
            return ob.skipped("link_to", "no bypasses");
        }
        let (a, b) = (a.unwrap_or(NO_ID), b.unwrap_or(NO_ID));
        for (x, other) in [(&ab, b), (&bb, a)] {
            let o = V::Num(other);
            c.set(x, "linked_to", &o)?;
            s.list_add(c, x, "connections", &o, false)?;
            if c.field(x, "active")?.eq_str("yes") {
                s.list_add(c, x, "active_connections", &o, false)?;
            }
        }
        ob.applied("link_to", Value::Nil)
    });
    // create_bypass = { owner type }: a new bypass of the megastructure (its `bypass`), in its system
    reg!("create_bypass", |s, ob, c, t| {
        let idv = tv(c, &t, "id")?;
        let mg = obj(c, "megastructures", &idv)?;
        if !mg.truthy() {
            return ob.skipped("create_bypass", "no megastructure");
        }
        if !ob.def(c, "common/bypass", &tv(c, &t, "bypass_type")?)?.truthy() {
            return ob.skipped("create_bypass", "unknown type");
        }
        let b = c.new_block()?;
        wraw(c, "append", (c.lv(&b)?, "type", tr(&t, "bypass_type")?, true))?;
        c.append(&b, "active", &V::s("yes"))?;
        let o = c.new_block()?;
        c.append(&o, "type", &V::Num(6.0))?;
        c.append(&o, "id", &idv)?;
        c.append(&b, "owner", &o)?;
        c.append(&b, "lock_country", &V::Num(NO_ID))?;
        c.append(&b, "lock_remaining_days", &V::Num(-1.0))?;
        c.append(&b, "is_manual_lock", &V::s("no"))?;
        let id = ob.create(c, "bypasses", &b)?;
        c.set(&mg, "bypass", &V::Num(id))?;
        if let Some(sid) = s.system_of_coord(c, &mg)? {
            let g = c.obj("galactic_object", sid)?;
            s.list_add(c, &g, "bypasses", &V::Num(id), false)?;
        }
        ob.applied("create_bypass", Value::Number(id))
    });
    // lock_bypass = { country duration } / renew_bypass_lock: lock_country, its days (renewed:
    // NGameplay DIMENSIONAL_LOCK_EXPIRATION_TIME, as when built [I])
    reg!("lock_bypass", |s, ob, c, t| {
        let b = obj(c, "bypasses", &tv(c, &t, "id")?)?;
        if !b.truthy() {
            return ob.skipped("lock_bypass", "no bypass");
        }
        if tv(c, &t, "renew")?.truthy() {
            if rf(&c.field(&b, "lock_country")?).is_none() {
                return ob.skipped("lock_bypass", "not locked");
            }
            let days = s.define(c, "NGameplay", "DIMENSIONAL_LOCK_EXPIRATION_TIME", 3600.0)?;
            wraw(c, "set", (c.lv(&b)?, "lock_remaining_days", days))?;
            return ob.applied("lock_bypass", Value::Nil);
        }
        let country = tv(c, &t, "country")?;
        if !obj(c, "country", &country)?.truthy() {
            return ob.skipped("lock_bypass", "no country");
        }
        c.set(&b, "lock_country", &country)?;
        let duration = tv(c, &t, "duration")?;
        c.set(&b, "lock_remaining_days", &if duration.truthy() { duration } else { V::Num(-1.0) })?;
        ob.applied("lock_bypass", Value::Nil)
    });
    // upgrade_megastructure_to = <type>: `upgrade = "<type>"`, `upgrade_finish_date` its build time
    // ahead [I]; finish_upgrade: the type becomes the upgrade's; set_halted = n days (-1: for
    // ever): `halted_days` [I]
    reg!("upgrade_megastructure", |s, ob, c, t| {
        let mg = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        if !mg.truthy() {
            return ob.skipped("upgrade_megastructure", "no megastructure");
        }
        if tv(c, &t, "finish")?.truthy() {
            let to = c.field(&mg, "upgrade")?.unq();
            if !to.truthy() {
                return ob.skipped("upgrade_megastructure", "no upgrade");
            }
            set_quoted(c, &mg, "type", c.lv(&to)?)?;
            remove_field(c, &mg, "upgrade")?;
            remove_field(c, &mg, "upgrade_finish_date")?;
            remove_field(c, &mg, "halted_days")?;
            return ob.applied("upgrade_megastructure", Value::Nil);
        }
        let d = ob.def(c, "common/megastructures", &tv(c, &t, "to")?)?;
        if !d.truthy() {
            return ob.skipped("upgrade_megastructure", "unknown type");
        }
        set_quoted(c, &mg, "upgrade", tr(&t, "to")?)?;
        let days = c.dfield(&d, "build_time")?.num().unwrap_or(0.0);
        let text = date_text(today(c)? + days);
        set_quoted(c, &mg, "upgrade_finish_date", c.str(&text)?)?;
        ob.applied("upgrade_megastructure", Value::Nil)
    });
    reg!("set_halted", |s, ob, c, t| {
        let mg = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        if !mg.truthy() {
            return ob.skipped("set_halted", "no megastructure");
        }
        wraw(c, "set", (c.lv(&mg)?, "halted_days", tr(&t, "days")?))?;
        ob.applied("set_halted", Value::Nil)
    });
    // set_overclock = <type> | { overclock cooldown }: `overclock`, the cooldown's end day
    // `overclock_cooldown_day` (the type's cooldown, NGameplay MEGASTRUCTURE_OVERCLOCK_COOLDOWN [I])
    reg!("set_overclock", |s, ob, c, t| {
        let mg = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        let d = ob.def(c, "common/megastructure_overclock_types", &tv(c, &t, "overclock")?)?;
        if !mg.truthy() || !d.truthy() {
            return ob.skipped("set_overclock", if mg.truthy() { "unknown type" } else { "no megastructure" });
        }
        set_quoted(c, &mg, "overclock", tr(&t, "overclock")?)?;
        if tv(c, &t, "cooldown")?.truthy() {
            let days = match c.dfield(&d, "cooldown")?.num() {
                Some(n) => n,
                None => need_num(&c.v(s.define(c, "NGameplay", "MEGASTRUCTURE_OVERCLOCK_COOLDOWN", 360.0)?), "cooldown")?,
            };
            c.set(&mg, "overclock_cooldown_day", &V::Num(today(c)? + days))?;
        }
        ob.applied("set_overclock", Value::Nil)
    });
    // set_owner of a megastructure: its `owner` [V: the save's owned ones]
    reg!("set_megastructure_owner", |s, ob, c, t| {
        let mg = obj(c, "megastructures", &tv(c, &t, "id")?)?;
        if !mg.truthy() || !obj(c, "country", &tv(c, &t, "country")?)?.truthy() {
            return ob.skipped("set_megastructure_owner", "no megastructure");
        }
        wraw(c, "set", (c.lv(&mg)?, "owner", tr(&t, "country")?))?;
        ob.applied("set_megastructure_owner", Value::Nil)
    });

    // --- the graphical side, kept so a save or a trigger reads it: `graphical_culture`
    // (graphical_culture reads it), `animation_state`, a planet's `trigger_megastructure_icon` [I]

    reg!("set_object_field", |s, ob, c, t| {
        let ids: Vec<Value> = match tr(&t, "ids")? {
            Value::Table(l) => l.sequence_values::<Value>().collect::<R<_>>()?,
            Value::Nil | Value::Boolean(false) => match tr(&t, "id")? {
                Value::Nil => Vec::new(),
                v => vec![v],
            },
            other => return Err(mlua::Error::RuntimeError(format!("bad argument #1 to 'ipairs' (table expected, got {})", other.type_name()))),
        };
        let store = text_of(c, &tv(c, &t, "store")?)?;
        let key: Value = tr(&t, "key")?;
        let quoted = tv(c, &t, "quoted")?.truthy();
        let mut any = false;
        for id in ids {
            let o = obj(c, &store, &c.v(id))?;
            if o.truthy() {
                if quoted {
                    let text = tostring(c, tr(&t, "value")?)?;
                    wraw(c, "set", (c.lv(&o)?, key.clone(), text, true))?;
                } else {
                    wraw(c, "set", (c.lv(&o)?, key.clone(), tr(&t, "value")?))?;
                }
                any = true;
            }
        }
        if !any {
            return ob.skipped("set_object_field", "no object");
        }
        ob.applied("set_object_field", Value::Nil)
    });

    // --- colonies and sectors: `system_locked` of the carrier [I]; a sector's `local_capital` [V];
    // a new sector (`sectors = { id = { name systems local_capital owner type } }` [V])

    reg!("set_sector_capital", |s, ob, c, t| {
        let sec = obj(c, "sectors", &tv(c, &t, "sector")?)?;
        if !sec.truthy() || !obj(c, "colony", &tv(c, &t, "colony")?)?.truthy() {
            return ob.skipped("set_sector_capital", "no sector");
        }
        wraw(c, "set", (c.lv(&sec)?, "local_capital", tr(&t, "colony")?))?;
        ob.applied("set_sector_capital", Value::Nil)
    });
    reg!("create_sector", |s, ob, c, t| {
        let system = tv(c, &t, "system")?;
        let sys = obj(c, "galactic_object", &system)?;
        if !sys.truthy() {
            return ob.skipped("create_sector", "no system");
        }
        if rf(&c.field(&sys, "sector")?).is_some() {
            return ob.skipped("create_sector", "in a sector");
        }
        let sec = c.new_block()?;
        let name = c.new_block()?;
        let n = tr(&t, "name")?;
        let n = if truthy(&n) { n } else { c.str("NEW_SECTOR")? };
        wraw(c, "append", (c.lv(&name)?, "key", n, true))?;
        c.append(&sec, "name", &name)?;
        let l = c.new_block()?;
        let tok = c.lua.create_table()?;
        tok.set("text", tostring(c, c.lv(&system)?)?)?;
        c.push(&l, &V::T(tok))?;
        c.append(&sec, "systems", &l)?;
        let sl = c.lv(&sec)?;
        wraw(c, "append", (sl.clone(), "local_capital", tr(&t, "colony")?))?;
        wraw(c, "append", (sl.clone(), "owner", tr(&t, "owner")?))?;
        c.append(&sec, "auto_expand", &V::s("yes"))?;
        let st = tr(&t, "sector_type")?;
        let st = if truthy(&st) { st } else { c.str("normal_sector")? };
        wraw(c, "append", (sl, "type", st, true))?;
        let id = ob.create(c, "sectors", &sec)?;
        c.set(&sys, "sector", &V::Num(id))?;
        let co = obj(c, "country", &tv(c, &t, "owner")?)?;
        if co.truthy() {
            s.list_add(c, &co, "sectors", &V::Num(id), false)?;
        }
        ob.applied("create_sector", Value::Number(id))
    });

    // --- psionic auras: `psionic_auras = { psionic_auras = { { country system type intensity } }
    // }` [I: the 2210 save's holder is empty]

    reg!("psionic_aura", |s, ob, c, t| {
        let system = tv(c, &t, "system")?;
        let (a, h) = s.aura_at(c, &system)?;
        let op = tv(c, &t, "op")?;
        if op.eq_str("spawn") {
            if !obj(c, "country", &tv(c, &t, "country")?)?.truthy() || !obj(c, "galactic_object", &system)?.truthy() {
                return ob.skipped("psionic_aura", "no country");
            }
            let aura_type = tr(&t, "aura_type")?;
            if let Some((a, _)) = a {
                wraw(c, "set", (c.lv(&a)?, "country", tr(&t, "country")?))?;
                if truthy(&aura_type) {
                    set_quoted(c, &a, "type", aura_type)?;
                }
                return ob.applied("psionic_aura", Value::Nil);
            }
            let b = c.new_block()?;
            let bl = c.lv(&b)?;
            wraw(c, "append", (bl.clone(), "country", tr(&t, "country")?))?;
            wraw(c, "append", (bl.clone(), "system", tr(&t, "system")?))?;
            if truthy(&aura_type) {
                wraw(c, "append", (bl, "type", aura_type, true))?;
            }
            c.append(&b, "intensity", &V::Num(0.0))?;
            c.push(&h, &b)?;
            return ob.applied("psionic_aura", Value::Nil);
        }
        let Some((a, pos)) = a else {
            return ob.skipped("psionic_aura", "no aura");
        };
        if op.eq_str("destroy") {
            c.remove_entry(&h, pos)?;
        } else if op.eq_str("set") {
            wraw(c, "set", (c.lv(&a)?, "intensity", tr(&t, "value")?))?;
        } else {
            let cur = c.field(&a, "intensity")?.num().unwrap_or(0.0);
            let v = need_num(&tv(c, &t, "value")?, "value")?;
            c.set(&a, "intensity", &V::Num(cur + v))?;
        }
        ob.applied("psionic_aura", Value::Nil)
    });

    // --- stations made by script: create_starbase (CGalacticObject::CreateStarbase through
    // engine.fleets.stations.create: the station ship, its fleet, the starbase record, the
    // system's ownership and borders), then its size, module and building; create_mining_station
    // (the planet's shipclass_orbital_station). The station rules (one starbase per planet, one
    // station per planet, a design of the class) are stations.can_create's; the costs are not paid
    // (an effect)

    reg!("create_starbase", |s, ob, c, t| {
        let st = c.require("engine.fleets.stations")?;
        if !obj(c, "country", &tv(c, &t, "country")?)?.truthy() || !obj(c, "planet", &tv(c, &t, "planet")?)?.truthy() {
            return ob.skipped("create_starbase", "no owner or planet");
        }
        let class: Value = st.get::<Table>("CLASS")?.get("shipclass_starbase")?;
        let r: MultiValue = st.get::<Function>("create")?.call((tr(&t, "country")?, tr(&t, "planet")?, class))?;
        let mut r = r.into_iter();
        let fid = r.next().unwrap_or(Value::Nil);
        let why = r.next().unwrap_or(Value::Nil);
        if !truthy(&fid) {
            let why = if truthy(&why) { tostring(c, why)? } else { "not made".to_string() };
            return ob.skipped("create_starbase", &why);
        }
        let built: Table = st.get("built")?;
        let last: Value = built.get(built.raw_len())?;
        let sbid = match &last {
            Value::Table(b) if c.v(b.get::<Value>("fleet")?).lua_eq(&c.v(fid.clone())) => b.get::<Value>("starbase")?,
            _ => Value::Nil,
        };
        if !truthy(&sbid) {
            return ob.skipped("create_starbase", "no starbase record");
        }
        let size: Value = tr(&t, "size")?;
        if truthy(&size) {
            let a = c.lua.create_table()?;
            a.set("id", sbid.clone())?;
            a.set("size", size)?;
            ob.effect(c, "set_starbase_size", a)?;
        }
        let design: Value = tr(&t, "design")?;
        if truthy(&design) {
            let did = match ob.m.get::<Value>("fleets")? {
                Value::Table(fl) => {
                    let designs: Table = fl.get("designs")?;
                    first(designs.get::<Function>("global")?.call(design)?)
                }
                _ => Value::Nil,
            };
            let sbv = c.v(sbid.clone());
            let sbo = obj(c, "starbase", &sbv)?;
            let sdi = if sbo.truthy() { c.field(&sbo, "ship_design_implementation")? } else { V::Nil };
            if truthy(&did) && sdi.is_block() {
                wraw(c, "set", (c.lv(&sdi)?, "design", did.clone()))?;
            }
            let ship = if sbo.truthy() { c.obj_of("ships", rf(&c.field(&sbo, "station")?))? } else { V::Nil };
            let ssdi = if ship.truthy() { c.field(&ship, "ship_design_implementation")? } else { V::Nil };
            if truthy(&did) && ssdi.is_block() {
                wraw(c, "set", (c.lv(&ssdi)?, "design", did))?;
            }
        }
        for (k, kind) in [("module", "module"), ("building", "building")] {
            let item: Value = tr(&t, k)?;
            if truthy(&item) {
                let a = c.lua.create_table()?;
                a.set("id", sbid.clone())?;
                a.set("kind", kind)?;
                a.set("slot", 1)?;
                a.set("item", item)?;
                ob.effect(c, "set_starbase_item", a)?;
            }
        }
        ob.applied("create_starbase", sbid)
    });
    reg!("create_mining_station", |s, ob, c, t| {
        let st = c.require("engine.fleets.stations")?;
        if !obj(c, "country", &tv(c, &t, "country")?)?.truthy() || !obj(c, "planet", &tv(c, &t, "planet")?)?.truthy() {
            return ob.skipped("create_mining_station", "no owner or planet");
        }
        let class: Value = st.get::<Table>("CLASS")?.get("shipclass_mining_station")?;
        let r: MultiValue = st.get::<Function>("create")?.call((tr(&t, "country")?, tr(&t, "planet")?, class))?;
        let mut r = r.into_iter();
        let fid = r.next().unwrap_or(Value::Nil);
        let why = r.next().unwrap_or(Value::Nil);
        if !truthy(&fid) {
            let why = if truthy(&why) { tostring(c, why)? } else { "not made".to_string() };
            return ob.skipped("create_mining_station", &why);
        }
        ob.applied("create_mining_station", fid)
    });

    // --- nebulas: top-level `nebula = { coordinate = { x y origin randomized visual_height } name
    // = { key } radius galactic_object = <id> ... }` [V: the save's nine]; the systems within the
    // radius of the centre's system (t.systems: the handler runs the effect in each)

    reg!("create_nebula", |s, ob, c, t| {
        let sys = obj(c, "galactic_object", &tv(c, &t, "id")?)?;
        let tree = c.wget("tree")?;
        if !sys.truthy() || !tree.truthy() {
            return ob.skipped("create_nebula", "no system");
        }
        let (x0, y0) = s.xy(c, &sys)?;
        let n = c.new_block()?;
        let cb = c.new_block()?;
        c.append(&cb, "x", &V::Num(x0))?;
        c.append(&cb, "y", &V::Num(y0))?;
        c.append(&cb, "origin", &V::Num(NO_ID))?;
        c.append(&cb, "randomized", &V::s("yes"))?;
        c.append(&cb, "visual_height", &V::Num(0.0))?;
        c.append(&n, "coordinate", &cb)?;
        let nb = c.new_block()?;
        let name = tr(&t, "name")?;
        let name = if truthy(&name) { name } else { c.str("NEBULA")? };
        wraw(c, "append", (c.lv(&nb)?, "key", name, true))?;
        c.append(&n, "name", &nb)?;
        wraw(c, "append", (c.lv(&n)?, "radius", tr(&t, "radius")?))?;
        let systems = c.lua.create_table()?;
        t.set("systems", systems.clone())?;
        let radius = tv(c, &t, "radius")?;
        for sid in c.all("galactic_object")? {
            let o = c.obj("galactic_object", sid)?;
            let oc = if o.truthy() { c.field(&o, "coordinate")? } else { V::Nil };
            if oc.is_block() {
                let dx = c.field(&oc, "x")?.num().unwrap_or(0.0) - x0;
                let dy = c.field(&oc, "y")?.num().unwrap_or(0.0) - y0;
                let r = need_num(&radius, "radius")?;
                if dx * dx + dy * dy <= r * r {
                    c.append(&n, "galactic_object", &V::Num(sid))?;
                    systems.raw_set(systems.raw_len() + 1, sid)?;
                }
            }
        }
        let Value::Table(nt) = c.lv(&n)? else { return Err(mlua::Error::RuntimeError("create_nebula: a block expected".into())) };
        c.push_raw(&tree, Value::Table(entry_of(c, "nebula", nt)?))?;
        ob.applied("create_nebula", Value::Nil)
    });

    // --- systems made or moved by script: the position the handler drew (x, y); hyperlane = yes:
    // the system's lanes replaced by one to the nearest system [I]

    reg!("move_system", |s, ob, c, t| {
        let idv = tv(c, &t, "id")?;
        let sys = obj(c, "galactic_object", &idv)?;
        let co = if sys.truthy() { c.field(&sys, "coordinate")? } else { V::Nil };
        if !co.is_block() {
            return ob.skipped("move_system", "no system");
        }
        let x = need_num(&tv(c, &t, "x")?, "x")?;
        let y = need_num(&tv(c, &t, "y")?, "y")?;
        c.set(&co, "x", &V::Num((x * 100.0 + 0.5).floor() / 100.0))?;
        c.set(&co, "y", &V::Num((y * 100.0 + 0.5).floor() / 100.0))?;
        if tv(c, &t, "hyperlane")?.truthy() {
            s.relink(c, &idv, x, y)?;
        }
        ob.applied("move_system", Value::Nil)
    });
    // spawn_system: the system (`galactic_object`: coordinate, name, star_class, hyperlane,
    // initializer, radii, starbases, sector, index, storm [V: save.lua write_system's form]) and
    // its star (the class's planet class [V: common/star_classes `planet = { key }`]); the
    // initializer's other planets are not made [I]; last_created_system
    reg!("spawn_system", |s, ob, c, t| {
        let cls = tv(c, &t, "star_class")?;
        let d = if cls.truthy() { ob.def(c, "common/star_classes", &cls)? } else { V::Nil };
        if !d.truthy() {
            return ob.skipped("spawn_system", "no star class");
        }
        let x = need_num(&tv(c, &t, "x")?, "x")?;
        let y = need_num(&tv(c, &t, "y")?, "y")?;
        let sys = c.new_block()?;
        let co = c.new_block()?;
        c.append(&co, "x", &V::Num((x * 100.0 + 0.5).floor() / 100.0))?;
        c.append(&co, "y", &V::Num((y * 100.0 + 0.5).floor() / 100.0))?;
        c.append(&co, "origin", &V::Num(NO_ID))?;
        c.append(&co, "randomized", &V::s("yes"))?;
        c.append(&co, "visual_height", &V::Num(3.65056))?;
        c.append(&sys, "coordinate", &co)?;
        let name = tr(&t, "name")?;
        let name = if truthy(&name) { name } else { c.str("NEW_SYSTEM")? };
        let nm = c.new_block()?;
        wraw(c, "append", (c.lv(&nm)?, "key", name.clone(), true))?;
        c.append(&sys, "name", &nm)?;
        let sid = ob.new_id(c, "galactic_object")?;
        // the star
        let pb = c.dfield(&d, "planet")?;
        let pc = if pb.is_block() { c.dfield(&pb, "key")?.unq() } else { V::Nil };
        if pc.truthy() {
            let p = c.new_block()?;
            c.append_q(&p, "planet_class", &pc, true)?;
            c.append(&p, "planet_size", &V::Num(c.dfield(&d, "planet_size")?.num().unwrap_or(30.0)))?;
            c.append(&p, "carrier_binary_flags", &V::Num(3.0))?;
            c.append(&p, "build_queue", &V::Num(NO_ID))?;
            let pn = c.new_block()?;
            wraw(c, "append", (c.lv(&pn)?, "key", name, true))?;
            c.append(&p, "name", &pn)?;
            let pcoord = c.new_block()?;
            c.append(&pcoord, "x", &V::Num(0.0))?;
            c.append(&pcoord, "y", &V::Num(0.0))?;
            c.append(&pcoord, "origin", &sid)?;
            c.append(&p, "coordinate", &pcoord)?;
            c.append(&p, "orbit", &V::Num(0.0))?;
            c.append_q(&p, "last_bombardment", &V::s("0.01.01"), true)?;
            c.append(&p, "planet_orbitals", &c.new_block()?)?;
            c.append(&p, "bombardment_damage", &V::Num(0.0))?;
            c.append(&p, "entity", &V::Num(0.0))?;
            let pid = ob.create(c, "planet", &p)?;
            c.append(&sys, "planet", &V::Num(pid))?;
        }
        c.append_q(&sys, "star_class", &cls, true)?;
        c.append(&sys, "hyperlane", &c.new_block()?)?;
        let init = tr(&t, "initializer")?;
        let init = if truthy(&init) { init } else { c.str("")? };
        wraw(c, "append", (c.lv(&sys)?, "initializer", init, true))?;
        c.append(&sys, "inner_radius", &V::Num(0.0))?;
        c.append(&sys, "outer_radius", &V::Num(0.0))?;
        let sbl = c.new_block()?;
        let tok = c.lua.create_table()?;
        tok.set("text", crate::world::lua_tostring(NO_ID))?;
        c.push(&sbl, &V::T(tok))?;
        c.append(&sys, "starbases", &sbl)?;
        c.append(&sys, "sector", &V::Num(NO_ID))?;
        c.append(&sys, "index", &V::Num(c.all("galactic_object")?.len() as f64))?;
        c.append(&sys, "storm", &V::Num(NO_ID))?;
        c.wcall("create", ("galactic_object", c.lv(&sid)?, c.lv(&sys)?))?;
        if tv(c, &t, "hyperlane")?.truthy() {
            s.relink(c, &sid, x, y)?;
        }
        ob.set_meta(c, "last_created_system", c.lv(&sid)?)?;
        ob.applied("spawn_system", c.lv(&sid)?)
    });

    // --- debris (`debris = { id = { country from_country from_fleet_name coordinate resources
    // stockpile_resources ship_size component date killed must_scavenge must_reanimate
    // must_research } }`: CDebris::WriteMembers 0x290aab0 [V the keys; I the values]): the ships'
    // sizes and their designs' components; destroy: the ships (or the fleet) taken away after

    reg!("spawn_debris", |s, ob, c, t| {
        let fleet = tv(c, &t, "fleet")?;
        let f = obj(c, "fleet", &fleet)?;
        if !f.truthy() || !obj(c, "country", &tv(c, &t, "country")?)?.truthy() {
            return ob.skipped("spawn_debris", "no fleet or country");
        }
        let rt = s.rt(c)?;
        let b = c.new_block()?;
        let bl = c.lv(&b)?;
        wraw(c, "append", (bl.clone(), "country", tr(&t, "country")?))?;
        let owner: Value = first(rt.get::<Function>("fleet_owner")?.call(c.lv(&fleet)?)?);
        let owner = if truthy(&owner) { owner } else { Value::Number(NO_ID) };
        wraw(c, "append", (bl.clone(), "from_country", owner))?;
        let name = c.field(&f, "name")?;
        if name.is_block() {
            let create = c.require("engine.fleets.create")?;
            let copy: Value = first(create.get::<Function>("copy")?.call(c.lv(&name)?)?);
            wraw(c, "append", (bl.clone(), "from_fleet_name", copy))?;
        }
        let mc = c.path(&f, &["movement_manager", "coordinate"])?;
        let co = c.new_block()?;
        for k in ["x", "y", "origin"] {
            let v = if mc.is_block() { c.field(&mc, k)? } else { V::Nil };
            let v = if v.truthy() { v } else { V::Num(if k == "origin" { NO_ID } else { 0.0 }) };
            c.append(&co, k, &v)?;
        }
        c.append(&b, "coordinate", &co)?;
        c.append(&b, "resources", &c.new_block()?)?;
        c.append(&b, "stockpile_resources", &c.new_block()?)?;
        let mut seen: HashSet<(bool, String)> = HashSet::new();
        let ships: Table = t.get("ships")?;
        for sid in ships.sequence_values::<Value>() {
            let sid = sid?;
            let size: Value = first(rt.get::<Function>("ship_size_of")?.call(sid.clone())?);
            if truthy(&size) {
                wraw(c, "append", (bl.clone(), "ship_size", size, true))?;
            }
            let ship = obj(c, "ships", &c.v(sid))?;
            let sdi = if ship.truthy() { c.field(&ship, "ship_design_implementation")? } else { V::Nil };
            let did = if sdi.is_block() { rf(&c.field(&sdi, "design")?) } else { None };
            for tpl in s.design_components(c, did)? {
                let key = match &tpl {
                    V::Num(n) => (true, crate::world::lua_tostring(*n)),
                    other => (false, text_of(c, other)?),
                };
                if seen.insert(key) {
                    c.append_q(&b, "component", &tpl, true)?;
                }
            }
        }
        let date = date_text(today(c)?);
        c.append_q(&b, "date", &V::s(&date), true)?;
        c.append(&b, "killed", &V::Num(ships.raw_len() as f64))?;
        for k in ["must_scavenge", "must_reanimate", "must_research"] {
            c.append(&b, k, &V::s(if tv(c, &t, k)?.truthy() { "yes" } else { "no" }))?;
        }
        let id = ob.create(c, "debris", &b)?;
        if tv(c, &t, "destroy")?.truthy() {
            let ship: Value = tr(&t, "ship")?;
            if truthy(&ship) {
                c.require("engine.fleets.destroy")?.get::<Function>("ship")?.call::<MultiValue>(ship)?;
            } else {
                c.require("engine.fleets.create")?.get::<Function>("kill")?.call::<MultiValue>(c.lv(&fleet)?)?;
            }
        }
        ob.applied("spawn_debris", Value::Number(id))
    });
    Ok(m)
}

//! Resource production, upkeep, costs and logistics as graph formulas over modifier values
//! (`graph/economy.lua`): the game's economic categories and resource tables.
//!
//! The game's formula for one entry of a resource table (`docs/modifiers.md`, from
//! `CEconomicUnitBase::ApplyModifiersToTable<N>` in 4.5.2): an entry of category C, read on a holder
//! H (the modifier node the unit reads: the colony's for jobs, the pop group's own, the country's for
//! ship designs), with a scale s (workforce / 100 for a job, size / 100 for a pop group):
//!
//! ```text
//!   out = s * (base + A) * (1 + max(MIN_MULT, G + P))
//!
//!   base  the table's amounts, each block counted when its trigger holds
//!   A     C's own add modifier for the resource, C_<res>_<table>_add (the parents' are not used)
//!   G     the global mults of C and of every ancestor, <a>_<table>_mult
//!   P     the per-resource mults of C and of every ancestor, <a>_<res>_<table>_mult
//!   MIN_MULT  NDefines.NEconomy.MIN_ECONOMIC_MODIFIER_MULT, -0.9 in vanilla
//! ```
//!
//! Triggered category modifiers (`triggered_<table>_modifier = { key = K ... }`) add their terms
//! (K_<res>_<table>_add/_mult, K_<table>_mult) when their trigger holds. Triggers are script: here
//! each is an input node (1 or 0) that the script layer sets.
//!
//! In the graph: one clamp node per (holder, category, table, resource) for the factor, shared by
//! every unit of that category on the holder; per entry a sum (base + A) and a product
//! (s * sum * factor). A change of one mult on the country marks the factors that read it and the
//! entries below them, nothing else.

use std::collections::{HashMap, HashSet};

use crate::core::{Class, NodeId, Op, READ};
use crate::modifiers::{HolderId, Tree, Ty};
use crate::script::{words, Item, Value};
use crate::util::FxHashMap;

pub const TABLES: [&str; 4] = ["cost", "produces", "upkeep", "logistics"];
pub const MIN_MULT: f64 = -0.9;

// categories --------------------------------------------------------------------------------------

/// A `triggered_<table>_modifier` of a category
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Triggered {
    pub table: String,
    pub key: Option<String>,
    pub add: bool,
    pub mult: bool,
    /// the trigger block (script)
    pub trigger: Option<Value>,
}

/// An economic category
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Category {
    pub name: String,
    pub parent: Option<String>,
    /// the tables it generates add modifiers for
    pub add: HashSet<String>,
    /// the tables it generates mult modifiers for
    pub mult: HashSet<String>,
    pub triggered: Vec<Triggered>,
    pub modifier_category: Option<String>,
    pub hidden: Option<bool>,
}

/// The economic categories
#[derive(Clone, Debug, Default)]
pub struct Categories {
    /// names in the order first added
    pub list: Vec<String>,
    byname: HashMap<String, Category>,
}

/// `^triggered_(%a+)_modifier$`
fn triggered_table(k: &str) -> Option<&str> {
    let t = k.strip_prefix("triggered_")?.strip_suffix("_modifier")?;
    (!t.is_empty() && t.bytes().all(|b| b.is_ascii_alphabetic())).then_some(t)
}

impl Categories {
    pub fn new() -> Categories {
        Categories::default()
    }

    /// adds (or replaces) a category; `cat.name` is set to `name`
    pub fn add(&mut self, name: &str, mut cat: Category) -> &Category {
        cat.name = name.to_string();
        if !self.byname.contains_key(name) {
            self.list.push(name.to_string());
        }
        self.byname.insert(name.to_string(), cat);
        &self.byname[name]
    }

    pub fn get(&self, name: &str) -> Option<&Category> {
        self.byname.get(name)
    }

    /// reads a parsed file of common/economic_categories; -> categories read
    pub fn read(&mut self, tree: &[Item]) -> usize {
        let mut count = 0;
        for e in tree {
            let Item::Pair { key, op, value: Value::Block(block) } = e else { continue };
            if op != "=" {
                continue;
            }
            let mut spec = Category::default();
            for m in block {
                let Item::Pair { key: k, value, .. } = m else { continue };
                match (k.as_str(), value) {
                    ("parent", Value::Text(t)) => spec.parent = Some(t.clone()),
                    ("generate_add_modifiers", _) => {
                        spec.add.extend(words(Some(value)).into_iter().map(String::from));
                    }
                    ("generate_mult_modifiers", _) => {
                        spec.mult.extend(words(Some(value)).into_iter().map(String::from));
                    }
                    ("modifier_category", Value::Text(t)) => spec.modifier_category = Some(t.clone()),
                    ("hidden", Value::Text(t)) => spec.hidden = Some(t == "yes"),
                    _ => {
                        if let Some(table) = triggered_table(k) {
                            let mut t = Triggered { table: table.to_string(), ..Default::default() };
                            if let Value::Block(fs) = value {
                                for f in fs {
                                    let Item::Pair { key: fk, value: fv, .. } = f else { continue };
                                    match fk.as_str() {
                                        "key" => t.key = fv.text().map(String::from),
                                        "modifier_types" => {
                                            for w in words(Some(fv)) {
                                                match w {
                                                    "add" => t.add = true,
                                                    "mult" => t.mult = true,
                                                    _ => {}
                                                }
                                            }
                                        }
                                        "trigger" => t.trigger = Some(fv.clone()),
                                        _ => {}
                                    }
                                }
                            }
                            spec.triggered.push(t);
                        }
                    }
                }
            }
            self.add(key, spec);
            count += 1;
        }
        count
    }

    /// the category and its ancestors, nearest first
    pub fn chain(&self, name: &str) -> Vec<&Category> {
        let mut list: Vec<&Category> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut cat = self.byname.get(name);
        while let Some(c) = cat {
            if !seen.insert(c.name.as_str()) {
                break;
            }
            list.push(c);
            cat = c.parent.as_deref().and_then(|p| self.byname.get(p));
        }
        list
    }

    /// the modifier names a category generates (the game's rules, `docs/modifiers.md`)
    pub fn generated<S: AsRef<str>>(&self, name: &str, resources: &[S]) -> Vec<String> {
        let mut names = Vec::new();
        let Some(cat) = self.byname.get(name) else { return names };
        for t in TABLES {
            if cat.mult.contains(t) {
                names.push(format!("{name}_{t}_mult"));
                for r in resources {
                    names.push(format!("{name}_{}_{t}_mult", r.as_ref()));
                }
            }
            if cat.add.contains(t) {
                for r in resources {
                    names.push(format!("{name}_{}_{t}_add", r.as_ref()));
                }
            }
        }
        for t in &cat.triggered {
            if let Some(key) = &t.key {
                if t.mult {
                    names.push(format!("{key}_{}_mult", t.table));
                }
                for (kind, on) in [("add", t.add), ("mult", t.mult)] {
                    if on {
                        for r in resources {
                            names.push(format!("{key}_{}_{}_{kind}", r.as_ref(), t.table));
                        }
                    }
                }
            }
        }
        names
    }
}

// formulas ----------------------------------------------------------------------------------------

/// One block of a resource table: amounts, counted when the trigger (an input node, 1 or 0) holds
#[derive(Clone, Debug, Default)]
pub struct Block {
    pub values: Vec<(String, f64)>,
    pub trigger: Option<NodeId>,
}

/// A unit's spec: its category and resource tables (by table name)
#[derive(Clone, Debug, Default)]
pub struct UnitSpec {
    pub category: String,
    pub tables: Vec<(String, Vec<Block>)>,
}

impl UnitSpec {
    fn table(&self, t: &str) -> Option<&[Block]> {
        self.tables.iter().find(|(n, _)| n == t).map(|(_, b)| b.as_slice())
    }
}

/// A unit's entries: per table, per resource, the product node
#[derive(Clone, Debug)]
pub struct Unit {
    pub holder: HolderId,
    pub scale: NodeId,
    pub tables: Vec<(String, Vec<(String, NodeId)>)>,
}

impl Unit {
    /// the entry node of (table, resource)
    pub fn get(&self, table: &str, resource: &str) -> Option<NodeId> {
        let (_, list) = self.tables.iter().find(|(t, _)| t == table)?;
        list.iter().find(|(r, _)| r == resource).map(|&(_, n)| n)
    }
}

/// The economy's formulas on a tree (the tree is passed to each call)
pub struct Economy {
    pub cats: Categories,
    pub resources: Vec<String>,
    pub min_mult: f64,
    factors: FxHashMap<HolderId, HashMap<String, NodeId>>,
    triggers: FxHashMap<HolderId, HashMap<String, NodeId>>,
}

impl Economy {
    pub fn new(cats: Categories, resources: Vec<String>, min_mult: Option<f64>) -> Economy {
        Economy {
            cats,
            resources,
            min_mult: min_mult.unwrap_or(MIN_MULT),
            factors: FxHashMap::default(),
            triggers: FxHashMap::default(),
        }
    }

    /// drops what was made for a holder (call when it is destroyed; the Lua's weak tables)
    pub fn forget(&mut self, holder: HolderId) {
        self.factors.remove(&holder);
        self.triggers.remove(&holder);
    }

    /// the trigger input of a triggered category modifier on a holder (index from 1 in the
    /// category's triggered list; 1 or 0, set by the script layer; 0 until then)
    pub fn trigger(&mut self, tree: &mut Tree, holder: HolderId, category: &str, index: usize) -> NodeId {
        let key = format!("{category}#{index}");
        let th = self.triggers.entry(holder).or_default();
        if let Some(&n) = th.get(&key) {
            return n;
        }
        let n = tree.g.input(0.0);
        th.insert(key, n);
        n
    }

    // add value(holder, name) * gate (an input node, or None for always) into the sum node s
    fn add_term(tree: &mut Tree, s: NodeId, holder: HolderId, name: &str, gate: Option<NodeId>) {
        let v = tree.node(holder, Ty::Name(name));
        let g = &mut tree.g;
        match gate {
            None => g.link(v, s, 1.0).expect("economy: link"),
            Some(gate) => {
                let p = g.product(1.0);
                g.link(gate, p, 1.0).expect("economy: link");
                g.link(v, p, 1.0).expect("economy: link");
                g.link(p, s, 1.0).expect("economy: link");
            }
        }
    }

    /// the factor 1 + max(min_mult, G + P) of (category, table, resource) on a holder
    pub fn factor(&mut self, tree: &mut Tree, holder: HolderId, category: &str, table: &str, resource: &str) -> NodeId {
        let key = format!("{category}|{table}|{resource}");
        if let Some(&n) = self.factors.get(&holder).and_then(|f| f.get(&key)) {
            return n;
        }
        let n = tree.g.clamp(1.0 + self.min_mult, f64::INFINITY, 1.0, READ);
        // (the chain's names and triggered lists, copied: trigger() needs &mut self)
        let chain: Vec<(String, bool, Vec<(usize, String)>)> = self
            .cats
            .chain(category)
            .into_iter()
            .map(|c| {
                let trig = c
                    .triggered
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t.table == table && t.mult && t.key.is_some())
                    .map(|(i, t)| (i + 1, t.key.clone().unwrap()))
                    .collect();
                (c.name.clone(), c.mult.contains(table), trig)
            })
            .collect();
        for (cname, mult, trig) in chain {
            if mult {
                Self::add_term(tree, n, holder, &format!("{cname}_{table}_mult"), None);
                Self::add_term(tree, n, holder, &format!("{cname}_{resource}_{table}_mult"), None);
            }
            for (i, key) in trig {
                let gate = self.trigger(tree, holder, &cname, i);
                Self::add_term(tree, n, holder, &format!("{key}_{table}_mult"), Some(gate));
                Self::add_term(tree, n, holder, &format!("{key}_{resource}_{table}_mult"), Some(gate));
            }
        }
        self.factors.entry(holder).or_default().insert(key, n);
        n
    }

    /// one entry: s * (base + A) * factor; base and scale are nodes (scale: None for 1); -> the
    /// product node, the sum node (base + A)
    #[allow(clippy::too_many_arguments)]
    pub fn entry(
        &mut self,
        tree: &mut Tree,
        holder: HolderId,
        category: &str,
        table: &str,
        resource: &str,
        base: NodeId,
        scale: Option<NodeId>,
    ) -> (NodeId, NodeId) {
        let sum = tree.g.sum(0.0);
        tree.g.link(base, sum, 1.0).expect("economy: link");
        if let Some(cat) = self.cats.get(category) {
            let add = cat.add.contains(table);
            let trig: Vec<(usize, String)> = cat
                .triggered
                .iter()
                .enumerate()
                .filter(|(_, t)| t.table == table && t.add && t.key.is_some())
                .map(|(i, t)| (i + 1, t.key.clone().unwrap()))
                .collect();
            if add {
                Self::add_term(tree, sum, holder, &format!("{category}_{resource}_{table}_add"), None);
            }
            for (i, key) in trig {
                let gate = self.trigger(tree, holder, category, i);
                Self::add_term(tree, sum, holder, &format!("{key}_{resource}_{table}_add"), Some(gate));
            }
        }
        let out = tree.g.product(1.0);
        if let Some(scale) = scale {
            tree.g.link(scale, out, 1.0).expect("economy: link");
        }
        tree.g.link(sum, out, 1.0).expect("economy: link");
        let f = self.factor(tree, holder, category, table, resource);
        tree.g.link(f, out, 1.0).expect("economy: link");
        (out, sum)
    }

    /// a unit: its tables' entries, with a scale input (1 by default)
    pub fn unit(&mut self, tree: &mut Tree, holder: HolderId, spec: &UnitSpec, scale: Option<f64>) -> Unit {
        let scale_node = tree.g.input(scale.unwrap_or(1.0));
        let mut unit = Unit { holder, scale: scale_node, tables: Vec::new() };
        for t in TABLES {
            let Some(blocks) = spec.table(t) else { continue };
            let mut bases: Vec<(String, NodeId)> = Vec::new();
            for b in blocks {
                for (r, amount) in &b.values {
                    let base = match bases.iter().find(|(x, _)| x == r) {
                        Some(&(_, n)) => n,
                        None => {
                            let n = tree.g.sum(0.0);
                            bases.push((r.clone(), n));
                            n
                        }
                    };
                    match b.trigger {
                        Some(trig) => tree.g.link(trig, base, *amount).expect("economy: link"),
                        None => {
                            let x = tree.g.base(base) + amount;
                            tree.g.set_base(base, x).expect("economy: set_base");
                        }
                    }
                }
            }
            let mut out = Vec::new();
            for (r, base) in bases {
                let (e, _) = self.entry(tree, holder, &spec.category, t, &r, base, Some(scale_node));
                out.push((r, e));
            }
            unit.tables.push((t.to_string(), out));
        }
        unit
    }

    pub fn set_scale(&self, tree: &mut Tree, unit: &Unit, scale: f64) {
        tree.g.set(unit.scale, scale).expect("economy: set_scale");
    }

    /// a total: a sum node; add entries with g.link(entry, total, count)
    pub fn total(&self, tree: &mut Tree, class: Option<Class>) -> NodeId {
        tree.g.add(Op::Sum, Some(0.0), class.unwrap_or(READ))
    }
}

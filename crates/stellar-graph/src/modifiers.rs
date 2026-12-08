//! The game's modifiers as nodes of a graph (`graph/modifiers.lua`).
//!
//! In the game every object with modifiers (country, planet, colony, pop group, fleet, ship,
//! leader, starbase, ...) has a modifier node (`NModifierNode::CModifierNode`, `docs/modifiers.md`):
//! a `CModifier` holding the sum of everything that applies to the object, rebuilt whole by the
//! object's `CalculateModifier` whenever anything in it is invalidated, and read by the objects below
//! it (a ship reads its fleet's, a fleet its country's, ...), scaled and filtered by modifier
//! category. Here the same tree is kept per modifier type. A holder is an object's modifier, and the
//! value of type T on holder H is one sum node:
//!
//! ```text
//!     value(H, T) = local(H, T) + sum over the parents P of H: scale(H, P) * value(P, T)
//! ```
//!
//! local(H, T) is the sum of the sources added to H (static modifiers, traits, edicts, timed
//! modifiers, ...); a parent passes T only when T's categories meet the link's category mask. Nodes
//! are made on demand: only the (holder, type) pairs that are read, and what they read, exist. A
//! change of one type on a country marks only that type's nodes below it, where the game rebuilds
//! every modifier of every object below it.
//!
//! ```
//! use stellar_graph::modifiers::{Definitions, Tree};
//! use stellar_graph::Graph;
//! let mut defs = Definitions::new();
//! defs.read_log("- ship_fire_rate_mult, Category: Ships\n").unwrap();
//! let ships = defs.mask(&["Ships"]).unwrap();
//! let mut tree = Tree::new(Graph::new(), defs);
//! let country = tree.holder("country", 1);
//! let fleet = tree.holder("fleet", 7);
//! let ship = tree.holder("ship", 42);
//! tree.link(fleet, country, 1.0, None).unwrap();      // the fleet reads the country's modifiers
//! tree.link(ship, fleet, 1.0, Some(ships as i64)).unwrap(); // only ship modifiers pass
//! tree.add(country, "edict:x", &[("ship_fire_rate_mult".into(), 0.1)]);
//! assert_eq!(tree.get(ship, "ship_fire_rate_mult".into()), 0.1);
//! ```
//!
//! Modifier types are named or numbered ([`Definitions::id`]); unknown names are added to the
//! definitions (without categories) when first used.

use std::collections::HashMap;

use crate::core::{Graph, NodeId, READ};
use crate::util::{FxHashMap, OrderedMap};

/// A modifier type's id (from 1)
pub type TypeId = u32;

/// A holder's id in its tree
pub type HolderId = u32;

/// A mask every category passes
pub const ALL: i64 = -1;

/// ModifierCategory (4.5.2, from the PDB): the bit of each label modifiers.log prints. "Ships" is
/// the whole ship mask (stations and the four kinds of ship), "All" every bit.
pub const CATEGORY: &[(&str, i32)] = &[
    ("Pops", 2),
    ("Orbital Stations", 4),
    ("Space Stations", 8),
    ("Military Ships", 16),
    ("Civilian Ships", 32),
    ("Science Ships", 64),
    ("Fleets", 128),
    ("Countries", 256),
    ("Armies", 512),
    ("Leaders", 1024),
    ("Planets", 2048),
    ("Ship Components", 4096),
    ("Pop Factions", 8192),
    ("Transport Ships", 16384),
    ("Deposits", 32768),
    ("Megastructures", 65536),
    ("Habitability", 131072),
    ("Starbases", 262144),
    ("Economic Units", 524288),
    ("Star Systems", 1048576),
    ("Waystations", 2097152),
    ("Federations", 4194304),
    ("Espionage", 8388608),
    ("AI Economy", 16777216),
    ("Ship Design Stats", 33554432),
    ("Astral Rift", 67108864),
    ("Cosmic Storm Influence Field", 134217728),
    ("Owned Ships", 268435456),
    ("Galactic Community", 536870912),
    ("Colony", 1073741824),
    ("Ships", 16508),
    ("All", -1),
];

/// The game's bit of a category label
pub fn category_bit(name: &str) -> Option<i32> {
    CATEGORY.iter().find(|(n, _)| *n == name).map(|&(_, b)| b)
}

/// The game's addition of an entry with a multiplier (`CModifier::AddModifierEntry`): value *
/// mult / 100000 in fixed point, truncated toward zero; exact in doubles below 2^53
#[inline]
pub fn fixed_scale(x: f64, mult: f64) -> f64 {
    let p = x * mult;
    (p - p % 100000.0) / 100000.0
}

/// A type, by id or by name
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ty<'a> {
    Id(TypeId),
    Name(&'a str),
}

impl<'a> From<&'a str> for Ty<'a> {
    fn from(s: &'a str) -> Self {
        Ty::Name(s)
    }
}

impl<'a> From<&'a String> for Ty<'a> {
    fn from(s: &'a String) -> Self {
        Ty::Name(s)
    }
}

impl From<TypeId> for Ty<'_> {
    fn from(id: TypeId) -> Self {
        Ty::Id(id)
    }
}

// definitions ----------------------------------------------------------------------------------

/// Modifier types (names, ids) and their categories (the game's ModifierCategory mask; labels as
/// modifiers.log prints them: "Pops", "Ships", "Economic Units")
#[derive(Clone, Debug, Default)]
pub struct Definitions {
    names: Vec<String>, // [id - 1]
    ids: HashMap<String, TypeId>,
    cats: Vec<i32>, // [id - 1]
    /// bits of labels the game does not have
    pub category_bits: HashMap<String, i32>,
}

impl Definitions {
    pub fn new() -> Definitions {
        Definitions::default()
    }

    /// the mask of a category label: the game's bit, or a bit for a label it does not have
    pub fn category(&self, name: &str) -> Result<i32, String> {
        category_bit(name)
            .or_else(|| self.category_bits.get(name).copied())
            .ok_or_else(|| format!("stellar.graph.modifiers: unknown modifier category '{}'", name))
    }

    /// the mask of category labels
    pub fn mask<S: AsRef<str>>(&self, names: &[S]) -> Result<i32, String> {
        let mut m = 0;
        for n in names {
            m |= self.category(n.as_ref())?;
        }
        Ok(m)
    }

    /// adds (or updates) a type; categories: a mask, None keeps the type's (0 for a new one)
    pub fn add(&mut self, name: &str, categories: Option<i32>) -> TypeId {
        let id = match self.ids.get(name) {
            Some(&id) => id,
            None => {
                self.names.push(name.to_string());
                self.cats.push(0);
                let id = self.names.len() as TypeId;
                self.ids.insert(name.to_string(), id);
                id
            }
        };
        if let Some(c) = categories {
            self.cats[id as usize - 1] = c;
        }
        id
    }

    /// adds a type with its category labels
    pub fn add_labels<S: AsRef<str>>(&mut self, name: &str, labels: &[S]) -> Result<TypeId, String> {
        let m = self.mask(labels)?;
        Ok(self.add(name, Some(m)))
    }

    /// the id of a type; unknown names are added
    pub fn id(&mut self, t: Ty) -> TypeId {
        match t {
            Ty::Id(id) => id,
            Ty::Name(name) => match self.ids.get(name) {
                Some(&id) => id,
                None => self.add(name, None),
            },
        }
    }

    /// the id of a known name
    pub fn find(&self, name: &str) -> Option<TypeId> {
        self.ids.get(name).copied()
    }

    pub fn name(&self, id: TypeId) -> Option<&str> {
        self.names.get((id as usize).wrapping_sub(1)).map(|s| s.as_str())
    }

    /// the categories of a type id (0: none, or not a type)
    #[inline]
    pub fn cats(&self, id: TypeId) -> i32 {
        self.cats.get((id as usize).wrapping_sub(1)).copied().unwrap_or(0)
    }

    /// the categories of a type (a name is added if unknown, as the Lua does)
    pub fn categories(&mut self, t: Ty) -> i32 {
        let id = self.id(t);
        self.cats(id)
    }

    /// the number of types
    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// reads modifiers.log ("- name, Category: A, B" lines); -> number of definitions read
    pub fn read_log(&mut self, text: &str) -> Result<usize, String> {
        let mut count = 0;
        for line in text.split('\n').filter(|l| !l.is_empty()) {
            if let Some((name, cats)) = parse_log_line(line) {
                let list: Vec<&str> = cats.split(',').filter(|c| !c.is_empty()).map(|c| c.trim()).collect();
                self.add_labels(name, &list)?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// the game's types made from its databases, without its log ([`crate::modifier_types`]): the
    /// same definitions as read_log of the modifiers.log of the same files; -> number made
    pub fn read_game(&mut self, folder: &dyn crate::modifier_types::Folder) -> Result<usize, String> {
        let list = crate::modifier_types::generate(folder);
        for (name, labels) in &list {
            self.add_labels(name, labels)?;
        }
        Ok(list.len())
    }

    /// [`Definitions::new`] then [`Definitions::read_game`]
    pub fn game(folder: &dyn crate::modifier_types::Folder) -> Result<Definitions, String> {
        let mut d = Definitions::new();
        d.read_game(folder)?;
        Ok(d)
    }
}

/// `^%- ([%w_]+), Category: ([^\r]*)` -> (name, categories)
pub(crate) fn parse_log_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("- ")?;
    let end = rest.bytes().position(|b| !(b.is_ascii_alphanumeric() || b == b'_')).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let (name, rest) = rest.split_at(end);
    let cats = rest.strip_prefix(", Category: ")?;
    let cats = match cats.find('\r') {
        Some(i) => &cats[..i],
        None => cats,
    };
    Some((name, cats))
}

// the tree --------------------------------------------------------------------------------------

/// A parent link of a holder
#[derive(Clone, Debug)]
pub struct Link {
    pub parent: HolderId,
    pub scale: f64,
    /// the category mask ([`ALL`]: everything passes)
    pub mask: i64,
    /// a fixed-point multiplier (1.0 = 100000), each entry truncated (`link_fixed`)
    pub fixed: Option<f64>,
    /// a fixed-point link's truncating node per type
    pub via: FxHashMap<TypeId, NodeId>,
}

/// A type on a holder: its local sum and its node (one lookup for both: a source's change reads
/// and writes both, and a cold holder costs a cache miss per table)
#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    /// the local sum (its own sources)
    value: f64,
    /// the value node, 0 while none is made
    node: NodeId,
    /// a source has had the type (the Lua's `values[t] ~= nil`)
    has_value: bool,
}

/// An object's modifier
#[derive(Clone, Debug)]
pub struct Holder {
    pub kind: String,
    pub key: u64,
    pub parents: Vec<Link>,
    /// the holders that read this one
    pub children: OrderedMap<HolderId, ()>,
    /// its sources (interned names), each (type, value), each type once
    sources: Sources,
    slots: FxHashMap<TypeId, Slot>,
    /// the value nodes made so far, (type, node) in the order made
    nodes: Vec<(TypeId, NodeId)>,
}

/// An interned source name
type SourceId = u32;

/// A holder's sources: a short list scanned (a holder has a few), indexed past 32. Removal moves the
/// last source into the hole (the order [`Tree::sources`] lists them in).
#[derive(Clone, Debug, Default)]
struct Sources {
    ids: Vec<SourceId>,
    vals: Vec<Vec<(TypeId, f64)>>,
    index: Option<FxHashMap<SourceId, usize>>,
}

impl Sources {
    const INDEX_FROM: usize = 32;

    #[inline]
    fn find(&self, id: SourceId) -> Option<usize> {
        match &self.index {
            Some(m) => m.get(&id).copied(),
            None => self.ids.iter().position(|&x| x == id),
        }
    }

    fn remove(&mut self, id: SourceId) -> Option<Vec<(TypeId, f64)>> {
        let i = self.find(id)?;
        self.ids.swap_remove(i);
        let v = self.vals.swap_remove(i);
        if let Some(m) = &mut self.index {
            m.remove(&id);
            if i < self.ids.len() {
                m.insert(self.ids[i], i);
            }
        }
        Some(v)
    }

    fn insert(&mut self, id: SourceId, v: Vec<(TypeId, f64)>) {
        if let Some(i) = self.find(id) {
            self.vals[i] = v;
            return;
        }
        self.ids.push(id);
        self.vals.push(v);
        let n = self.ids.len();
        match &mut self.index {
            Some(m) => {
                m.insert(id, n - 1);
            }
            None if n > Self::INDEX_FROM => {
                self.index = Some(self.ids.iter().enumerate().map(|(i, &x)| (x, i)).collect());
            }
            None => {}
        }
    }
}

impl Holder {
    /// the local sum of a type (its own sources, not its parents')
    #[inline]
    pub fn value(&self, t: TypeId) -> f64 {
        self.slots.get(&t).map_or(0.0, |s| s.value)
    }

    /// the (type, local sum) of every type a source has had (any order)
    pub fn values(&self) -> impl Iterator<Item = (TypeId, f64)> + '_ {
        self.slots.iter().filter(|(_, s)| s.has_value).map(|(&t, s)| (t, s.value))
    }

    /// the value node of a type, if made
    #[inline]
    pub fn node(&self, t: TypeId) -> Option<NodeId> {
        self.slots.get(&t).and_then(|s| (s.node != 0).then_some(s.node))
    }

    /// the (type, node) of every value node made, in the order made
    pub fn nodes(&self) -> &[(TypeId, NodeId)] {
        &self.nodes
    }
}

/// The tree: the graph it builds on, the definitions, the holders
pub struct Tree {
    pub g: Graph,
    pub defs: Definitions,
    holders: Vec<Option<Holder>>,
    source_ids: FxHashMap<String, SourceId>,
    source_names: Vec<String>,
    by_kind: HashMap<String, FxHashMap<u64, HolderId>>,
    nholders: usize,
    nnodes: usize,
    owner: FxHashMap<NodeId, (HolderId, TypeId)>,
}

impl Tree {
    pub fn new(g: Graph, defs: Definitions) -> Tree {
        Tree {
            g,
            defs,
            holders: Vec::new(),
            source_ids: FxHashMap::default(),
            source_names: Vec::new(),
            by_kind: HashMap::new(),
            nholders: 0,
            nnodes: 0,
            owner: FxHashMap::default(),
        }
    }

    #[inline]
    fn passes(&self, t: TypeId, mask: i64) -> bool {
        mask == ALL || self.defs.cats(t) & (mask as i32) != 0
    }

    #[inline]
    fn h(&self, h: HolderId) -> &Holder {
        self.holders[h as usize].as_ref().expect("stellar.graph.modifiers: a destroyed holder")
    }

    #[inline]
    fn hm(&mut self, h: HolderId) -> &mut Holder {
        self.holders[h as usize].as_mut().expect("stellar.graph.modifiers: a destroyed holder")
    }

    /// a holder (None: destroyed)
    pub fn get_holder(&self, h: HolderId) -> Option<&Holder> {
        self.holders.get(h as usize).and_then(|x| x.as_ref())
    }

    /// the holder and type of a value node
    pub fn owner(&self, n: NodeId) -> Option<(HolderId, TypeId)> {
        self.owner.get(&n).copied()
    }

    pub fn nholders(&self) -> usize {
        self.nholders
    }

    pub fn nnodes(&self) -> usize {
        self.nnodes
    }

    // the edge of a link for type t: the parent's node pn into the child's node n. A fixed-point
    // link goes through a node of its own per type that truncates as the game does.
    fn connect(&mut self, child: HolderId, li: usize, pn: NodeId, n: NodeId, t: TypeId) {
        let link = &self.h(child).parents[li];
        let (scale, fixed) = (link.scale, link.fixed);
        match fixed {
            None => self.g.link(pn, n, scale).expect("stellar.graph.modifiers: link"),
            Some(mult) => {
                let f = self.g.func(move |gr: &Graph, x| fixed_scale(gr.in_value(x, 0), mult), READ);
                self.g.link(pn, f, 1.0).expect("stellar.graph.modifiers: link");
                self.g.link(f, n, 1.0).expect("stellar.graph.modifiers: link");
                self.hm(child).parents[li].via.insert(t, f);
            }
        }
    }

    fn disconnect(&mut self, child: HolderId, li: usize, pn: NodeId, n: NodeId, t: TypeId) {
        if self.h(child).parents[li].fixed.is_none() {
            self.g.unlink(pn, n).expect("stellar.graph.modifiers: unlink");
            return;
        }
        if let Some(f) = self.hm(child).parents[li].via.remove(&t) {
            self.g.remove(f).expect("stellar.graph.modifiers: remove");
        }
    }

    // the value node of type t on holder h, made on demand with its parents' nodes
    fn node_id(&mut self, h: HolderId, t: TypeId) -> NodeId {
        if let Some(n) = self.h(h).node(t) {
            return n;
        }
        self.g.tick("modifier node made");
        let base = self.h(h).value(t);
        let n = self.g.sum(base);
        let hm = self.hm(h);
        hm.slots.entry(t).or_default().node = n;
        hm.nodes.push((t, n));
        self.owner.insert(n, (h, t));
        self.nnodes += 1;
        for li in 0..self.h(h).parents.len() {
            let (parent, mask) = {
                let l = &self.h(h).parents[li];
                (l.parent, l.mask)
            };
            if self.passes(t, mask) {
                let pn = self.node_id(parent, t);
                self.connect(h, li, pn, n, t);
            }
        }
        n
    }

    /// the holder of an object (made if new)
    pub fn holder(&mut self, kind: &str, key: u64) -> HolderId {
        if let Some(&h) = self.by_kind.get(kind).and_then(|m| m.get(&key)) {
            return h;
        }
        let h = self.holders.len() as HolderId;
        self.holders.push(Some(Holder {
            kind: kind.to_string(),
            key,
            parents: Vec::new(),
            children: OrderedMap::new(),
            sources: Sources::default(),
            slots: FxHashMap::default(),
            nodes: Vec::new(),
        }));
        self.by_kind.entry(kind.to_string()).or_default().insert(key, h);
        self.nholders += 1;
        h
    }

    pub fn find(&self, kind: &str, key: u64) -> Option<HolderId> {
        self.by_kind.get(kind).and_then(|m| m.get(&key)).copied()
    }

    // the (type, node) pairs of a holder, in order (a copy: the caller changes the graph)
    fn node_list(&self, h: HolderId) -> Vec<(TypeId, NodeId)> {
        self.h(h).nodes.clone()
    }

    fn add_link(&mut self, child: HolderId, link: Link) -> usize {
        let parent = link.parent;
        let c = self.hm(child);
        c.parents.push(link);
        let li = c.parents.len() - 1;
        self.hm(parent).children.insert(child, ());
        li
    }

    /// child reads parent's modifiers, times scale, the types whose categories meet mask (None:
    /// all); an error if the pair is linked already
    pub fn link(&mut self, child: HolderId, parent: HolderId, scale: f64, mask: Option<i64>) -> Result<(), String> {
        let mask = mask.unwrap_or(ALL);
        if self.h(child).parents.iter().any(|l| l.parent == parent) {
            return Err("stellar.graph.modifiers: already linked".to_string());
        }
        self.add_link(child, Link { parent, scale, mask, fixed: None, via: FxHashMap::default() });
        for (t, n) in self.node_list(child) {
            if self.passes(t, mask) {
                let pn = self.node_id(parent, t);
                self.g.link(pn, n, scale).expect("stellar.graph.modifiers: link");
            }
        }
        Ok(())
    }

    /// The game's AddModifierNode(child, parent, mult, filter) with values in raw fixed point
    /// (1.0 = 100000): child reads parent's values times mult / 100000, each entry truncated
    /// toward zero, the types whose categories meet the filter (0, -1 and None: all). Unlike
    /// [`Tree::link`], a pair can be linked more than once (the game adds some parents twice, with
    /// different filters); unlink removes every link of the pair. -> the link's index in the
    /// child's parents
    pub fn link_fixed(&mut self, child: HolderId, parent: HolderId, mult: Option<f64>, filter: Option<i64>) -> usize {
        let filter = match filter {
            None | Some(0) | Some(-1) => ALL,
            Some(f) => f,
        };
        let fixed = match mult {
            Some(m) if m != 100000.0 => Some(m),
            _ => None,
        };
        let li = self.add_link(child, Link { parent, scale: 1.0, mask: filter, fixed, via: FxHashMap::default() });
        for (t, n) in self.node_list(child) {
            if self.passes(t, filter) {
                let pn = self.node_id(parent, t);
                self.connect(child, li, pn, n, t);
            }
        }
        li
    }

    /// removes every link of child to parent; -> whether there was one
    pub fn unlink(&mut self, child: HolderId, parent: HolderId) -> bool {
        let mut found = false;
        let mut i = self.h(child).parents.len();
        while i > 0 {
            i -= 1;
            if self.h(child).parents[i].parent != parent {
                continue;
            }
            let mask = self.h(child).parents[i].mask;
            for (t, n) in self.node_list(child) {
                let pn = self.h(parent).node(t);
                if let Some(pn) = pn {
                    if self.passes(t, mask) {
                        self.disconnect(child, i, pn, n, t);
                    }
                }
            }
            self.hm(child).parents.remove(i);
            found = true;
        }
        if found {
            self.hm(parent).children.remove(&child);
        }
        found
    }

    /// changes the scale of child's link to parent; -> whether there was one (an error for a
    /// fixed-point link: unlink and link it again)
    pub fn set_scale(&mut self, child: HolderId, parent: HolderId, scale: f64) -> Result<bool, String> {
        let Some(li) = self.h(child).parents.iter().position(|l| l.parent == parent) else { return Ok(false) };
        if self.h(child).parents[li].fixed.is_some() {
            return Err(
                "stellar.graph.modifiers: set_scale of a fixed-point link (unlink and link it again)".to_string()
            );
        }
        self.hm(child).parents[li].scale = scale;
        let mask = self.h(child).parents[li].mask;
        for (t, n) in self.node_list(child) {
            if let Some(pn) = self.h(parent).node(t) {
                if self.passes(t, mask) {
                    self.g.set_coef(pn, n, scale).expect("stellar.graph.modifiers: set_coef");
                }
            }
        }
        Ok(true)
    }

    #[inline]
    fn add_value(&mut self, h: HolderId, t: TypeId, v: f64) {
        let slot = self.hm(h).slots.entry(t).or_default();
        let x = slot.value + v;
        slot.value = x;
        slot.has_value = true;
        let n = slot.node;
        if n != 0 {
            self.g.set_base(n, x).expect("stellar.graph.modifiers: set_base");
        }
    }

    fn source_id(&mut self, name: &str) -> SourceId {
        if let Some(&id) = self.source_ids.get(name) {
            return id;
        }
        let id = self.source_names.len() as SourceId;
        self.source_names.push(name.to_string());
        self.source_ids.insert(name.to_string(), id);
        id
    }

    /// the names of a holder's sources
    pub fn sources(&self, h: HolderId) -> Vec<String> {
        self.h(h).sources.ids.iter().map(|&id| self.source_names[id as usize].clone()).collect()
    }

    /// the (type, value) pairs of a source on a holder
    pub fn source(&self, h: HolderId, name: &str) -> Option<&[(TypeId, f64)]> {
        let id = *self.source_ids.get(name)?;
        let s = &self.get_holder(h)?.sources;
        s.find(id).map(|i| s.vals[i].as_slice())
    }

    // a source's values out (its storage back, to reuse)
    fn take_source(&mut self, h: HolderId, id: SourceId) -> Option<Vec<(TypeId, f64)>> {
        let stored = self.hm(h).sources.remove(id)?;
        for &(t, v) in &stored {
            self.add_value(h, t, -v);
        }
        Some(stored)
    }

    fn add_iter(&mut self, h: HolderId, source: &str, values: impl Iterator<Item = (TypeId, f64)>, n: usize) {
        let sid = self.source_id(source);
        let mut stored = match self.take_source(h, sid) {
            Some(mut v) => {
                v.clear();
                v
            }
            None => Vec::with_capacity(n),
        };
        for (id, v) in values {
            match stored.iter_mut().find(|(s, _)| *s == id) {
                Some(e) => e.1 += v,
                None => stored.push((id, v)),
            }
            self.add_value(h, id, v);
        }
        self.hm(h).sources.insert(sid, stored);
    }

    /// adds (or replaces) a source on a holder: (type, value) pairs
    pub fn add(&mut self, h: HolderId, source: &str, values: &[(Ty, f64)]) {
        let ids: Vec<(TypeId, f64)> = values.iter().map(|&(t, v)| (self.defs.id(t), v)).collect();
        self.add_iter(h, source, ids.into_iter(), values.len());
    }

    /// [`Tree::add`] with type ids
    pub fn add_ids(&mut self, h: HolderId, source: &str, values: &[(TypeId, f64)]) {
        self.add_iter(h, source, values.iter().copied(), values.len());
    }

    /// removes a source; -> whether there was one
    pub fn remove(&mut self, h: HolderId, source: &str) -> bool {
        match self.source_ids.get(source) {
            Some(&id) => self.take_source(h, id).is_some(),
            None => false,
        }
    }

    /// the node of a type on a holder (to read it or build formulas on it)
    pub fn node(&mut self, h: HolderId, t: Ty) -> NodeId {
        let id = self.defs.id(t);
        self.node_id(h, id)
    }

    /// the exact value of a type on a holder
    pub fn get(&mut self, h: HolderId, t: Ty) -> f64 {
        let n = self.node(h, t);
        self.g.get(n)
    }

    /// the value of a type on a holder if it is known without computing (a node made and clean):
    /// what a reader on another thread may take from `&Tree`
    pub fn peek(&self, h: HolderId, t: TypeId) -> Option<f64> {
        let n = self.get_holder(h)?.node(t)?;
        self.g.value_if_clean(n)
    }

    /// the local sum of a type on a holder (its own sources, not its parents')
    pub fn local_value(&mut self, h: HolderId, t: Ty) -> f64 {
        let id = self.defs.id(t);
        self.h(h).value(id)
    }

    /// removes a holder: its links and its nodes (the children lose what they read from it). Its
    /// id is not used again.
    pub fn destroy(&mut self, h: HolderId) {
        if self.get_holder(h).is_none() {
            return;
        }
        let children: Vec<HolderId> = self.h(h).children.keys().copied().collect();
        for child in children {
            self.unlink(child, h);
        }
        while let Some(p) = self.h(h).parents.last().map(|l| l.parent) {
            self.unlink(h, p);
        }
        for (_, n) in self.node_list(h) {
            self.g.remove(n).expect("stellar.graph.modifiers: remove");
            self.owner.remove(&n);
            self.nnodes -= 1;
        }
        let holder = self.holders[h as usize].take().unwrap();
        if let Some(m) = self.by_kind.get_mut(&holder.kind) {
            if m.get(&holder.key) == Some(&h) {
                m.remove(&holder.key);
            }
        }
        self.nholders -= 1;
    }
}

#[allow(dead_code)]
fn assert_send_sync() {
    fn is<T: Send + Sync>() {}
    is::<Tree>();
}

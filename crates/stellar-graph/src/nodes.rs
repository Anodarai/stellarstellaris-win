//! The game's modifier nodes, every one of them, as a modifier tree (`graph/nodes.lua`): the graph
//! in place of the game's node system (`docs/modifiers.md`, "Per-object modifier nodes";
//! `docs/modifier_graph.md`).
//!
//! Every object with modifiers has a node (`NModifierNode::CModifierNode`) whose value set is the
//! sum of its parts (`CModifier::_Added`): each part a whole value set added with a multiplier
//! (fixed point, 1.0 = 100000, each entry truncated toward zero) and a category filter (a type
//! passes when its categories meet the filter; 0 and -1 pass everything). A part is a parent node
//! (AddModifierNode: a clone of the parent's values) or one of the node's own sources (static, timed
//! and triggered modifiers, traits, technologies, a ship's components, ...). Here a node is a
//! holder, its parents are links and its own parts are local sources:
//!
//! ```text
//!     value(H, T) = own(H, T) + sum over the links P -> H: trunc(mult * value(P, T)), T passes
//! ```
//!
//! so every value the game holds is a node of the graph: a change marks the types it changes,
//! below the holder it changes, where the game rebuilds every node below it, whole.
//!
//! A snapshot of the game's nodes ([`Snapshot`]: `stellar.modifier_capture` read in the game, or a
//! capture file) has values in raw fixed point, types by name; children are the ids of the nodes
//! that read the node (`_ChildNodes`, registered by AddModifierNode). With children, each parent is
//! matched to the part that is its clone, and the parents that added nothing are linked too.
//! Without them (an older capture) a part equal to the values of a node of a category it reads
//! ([`READS`]) is taken for that node: right for every value, but where several nodes have the same
//! values the choice is a guess.
//!
//! ```text
//!   let snap = read_capture(&text);
//!   let mut mirror = Mirror::build(Graph::new(), defs, &snap);
//!   let report = mirror.compare(&snap);   // every value of every node against the game's
//!   println!("{}", format_report(&report));
//! ```

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::core::Graph;
use crate::modifiers::{Definitions, HolderId, Tree, Ty, TypeId, ALL};
use crate::util::{FxHashMap, OrderedMap};

/// EModifierNodeCategory (4.5.2 PDB), as stellar.modifier_capture names them (index = value)
pub const CATEGORIES: [&str; 34] = [
    "CountryRelayNetwork",
    "Country",
    "GalacticObjectTimed",
    "GalacticObjectLeader",
    "GalacticObjectCosmicStorm",
    "GalacticObjectPsionicAura",
    "GalacticObjectPopJob",
    "GalacticObjectBuilding",
    "LeaderSkill",
    "Federation",
    "GalacticCommunity",
    "EspionageOperation",
    "Sector",
    "SpyNetwork",
    "Orbital",
    "CosmicStorm",
    "Planet",
    "Colony",
    "AstralRift",
    "Leader",
    "MegaStructure",
    "MegaStructureSystem",
    "PopGroup",
    "Fleet",
    "StarbaseExternal",
    "StarbaseCountry",
    "StarbaseSystem",
    "StarbasePlanet",
    "StarbaseDefensePlatform",
    "Starbase",
    "Army",
    "Ship",
    "WaystationNetworkSystem",
    "WaystationNetworkCountry",
];

/// The categories each category reads: the declared dependencies of each node type (the
/// SDependencies of `CModifierNode<...>`, `docs/modifiers.md`). The PDB names of Colony, PopGroup
/// and Army are truncated; their lists are completed with the parents the 2210 capture shows them
/// reading by content with a filter of their own (PopGroup <- Country: Habitability). Only used
/// without the children of a capture.
pub const READS: &[(&str, &[&str])] = &[
    ("Country", &["Federation", "StarbaseCountry", "WaystationNetworkCountry"]),
    ("EspionageOperation", &["SpyNetwork"]),
    ("SpyNetwork", &["Country", "LeaderSkill"]),
    (
        "Planet",
        &[
            "GalacticObjectLeader",
            "Sector",
            "StarbaseSystem",
            "CountryRelayNetwork",
            "GalacticObjectCosmicStorm",
            "GalacticObjectPsionicAura",
            "Country",
            "StarbasePlanet",
            "MegaStructureSystem",
        ],
    ),
    ("Colony", &["Planet", "Ship"]),
    ("AstralRift", &["Country"]),
    ("Leader", &["Country"]),
    ("MegaStructure", &["LeaderSkill", "Country"]),
    ("PopGroup", &["Colony", "Country"]),
    (
        "Fleet",
        &[
            "GalacticObjectTimed",
            "GalacticObjectLeader",
            "Sector",
            "Orbital",
            "LeaderSkill",
            "Country",
            "GalacticObjectPsionicAura",
            "GalacticObjectCosmicStorm",
            "Starbase",
            "StarbaseSystem",
            "MegaStructureSystem",
        ],
    ),
    (
        "Starbase",
        &[
            "GalacticObjectLeader",
            "Sector",
            "StarbaseExternal",
            "GalacticObjectCosmicStorm",
            "GalacticObjectPsionicAura",
            "Country",
            "CountryRelayNetwork",
            "WaystationNetworkSystem",
        ],
    ),
    ("Army", &["LeaderSkill", "Country", "Colony", "Ship"]),
    ("Ship", &["Fleet", "StarbaseDefensePlatform", "StarbasePlanet"]),
];

fn reads(category: &str, parent: &str) -> bool {
    READS.iter().any(|(c, list)| *c == category && list.contains(&parent))
}

fn passes(defs: &mut Definitions, t: &str, filter: i64) -> bool {
    if filter == 0 || filter == -1 {
        return true;
    }
    defs.categories(Ty::Name(t)) & (filter as i32) != 0
}

/// The game's addition of an entry with a multiplier: value * mult / 100000, truncated toward zero
pub fn fixed_scale(x: f64, mult: f64) -> f64 {
    if mult == 100000.0 {
        return x;
    }
    crate::modifiers::fixed_scale(x, mult)
}

/// Values by type name, in the order read, each name once
pub type Values = Vec<(String, i64)>;

/// A canonical text of a value set: what a part and the node it is a clone of share
pub fn key_of(values: &[(String, i64)]) -> String {
    let mut list: Vec<String> = values.iter().map(|(t, v)| format!("{}={}", t, v)).collect();
    list.sort();
    list.join(",")
}

fn add_value(map: &mut Values, k: &str, v: i64) {
    match map.iter_mut().find(|(n, _)| n == k) {
        Some(e) => e.1 += v,
        None => map.push((k.to_string(), v)),
    }
}

/// One part of a node: a value set added with a multiplier and a filter
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub mult: i64,
    pub filter: i64,
    pub values: Values,
    pub key: String,
}

impl Part {
    pub fn new(mult: i64, filter: i64, values: Values) -> Part {
        let key = key_of(&values);
        Part { mult, filter, values, key }
    }
}

/// One node of a capture (or a parent read with its values only: no parts)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureNode {
    pub id: u64,
    pub category: String,
    pub owner: Option<u64>,
    pub invalid: bool,
    pub values: Values,
    pub parts: Vec<Part>,
    pub children: Option<Vec<u64>>,
    pub depth: Option<i64>,
    pub categories: Option<i64>,
    /// [`key_of`] the values ([`CaptureNode::prepare`])
    pub key: String,
}

impl CaptureNode {
    /// a node with its keys computed
    pub fn new(id: u64, category: &str, values: Values, parts: Vec<Part>) -> CaptureNode {
        let mut n = CaptureNode { id, category: category.to_string(), values, parts, ..Default::default() };
        n.prepare();
        n
    }

    /// computes the content keys of the node and its parts (after changing their values)
    pub fn prepare(&mut self) {
        self.key = key_of(&self.values);
        for p in &mut self.parts {
            p.key = key_of(&p.values);
        }
    }
}

/// A snapshot of the game's nodes
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub nodes: Vec<CaptureNode>,
    pub has_children: bool,
}

// reading a capture file ------------------------------------------------------------------------

// gmatch("([^,=]+)=(-?%d+)")
fn parse_values(s: &str) -> Values {
    let mut map = Values::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let mut j = i;
        while j < b.len() && b[j] != b',' && b[j] != b'=' {
            j += 1;
        }
        if j > i && j < b.len() && b[j] == b'=' {
            let mut k = j + 1;
            if k < b.len() && b[k] == b'-' {
                k += 1;
            }
            let d0 = k;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > d0 {
                let v: i64 = s[j + 1..k].parse().unwrap_or(0);
                add_value(&mut map, &s[i..j], v);
                i = k;
                continue;
            }
        }
        i += 1;
    }
    map
}

// Lua's tonumber of a decimal field
fn number(s: &str) -> Option<i64> {
    let t = s.trim();
    t.parse::<i64>().ok().or_else(|| t.parse::<f64>().ok().filter(|x| x.is_finite() && x.fract() == 0.0).map(|x| x as i64))
}

/// A `stellar.modifier_capture.dump` file (id, category, owner, invalid, values, parts, and
/// children when the capture has them)
pub fn read_capture(text: &str) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut first = true;
    for line in text.split('\n').filter(|l| !l.is_empty()) {
        if first {
            first = false;
            continue;
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(id) = number(cols[0]) else { continue };
        // the owner is the object's id, unsigned (older captures wrote it as a signed int32)
        let owner = cols.get(2).and_then(|s| number(s)).map(|o| if o < 0 { (o + 4294967296) as u64 } else { o as u64 });
        let mut n = CaptureNode {
            id: id as u64,
            category: cols.get(1).unwrap_or(&"").to_string(),
            owner,
            invalid: cols.get(3).copied() != Some("0"),
            values: parse_values(cols.get(4).unwrap_or(&"")),
            ..Default::default()
        };
        if let Some(parts) = cols.get(5).filter(|s| !s.is_empty()) {
            for p in parts.split(';').filter(|p| !p.is_empty()) {
                // ^(-?%d+)|(-?%d+)|(.*)$
                let mut it = p.splitn(3, '|');
                let (Some(m), Some(f), Some(pv)) = (it.next(), it.next(), it.next()) else { continue };
                let int = |s: &str| {
                    let d = s.strip_prefix('-').unwrap_or(s);
                    (!d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok()).flatten()
                };
                if let (Some(m), Some(f)) = (int(m), int(f)) {
                    n.parts.push(Part::new(m, f, parse_values(pv)));
                }
            }
        }
        if let Some(c) = cols.get(6) {
            snap.has_children = true;
            let mut children = Vec::new();
            for run in c.split(|ch: char| !ch.is_ascii_digit()).filter(|r| !r.is_empty()) {
                children.push(run.parse::<u64>().unwrap_or(0));
            }
            n.children = Some(children);
            n.depth = cols.get(7).and_then(|s| number(s));
            n.categories = cols.get(8).and_then(|s| number(s));
        }
        n.prepare();
        snap.nodes.push(n);
    }
    snap
}

/// A snapshot in the format of `stellar.modifier_capture.dump` ([`read_capture`] reads it back)
pub fn format_capture(snap: &Snapshot) -> String {
    let text = |values: &Values| values.iter().map(|(t, v)| format!("{}={}", t, v)).collect::<Vec<_>>().join(",");
    let mut out = String::from("id\tcategory\towner\tinvalid\tvalues\tparts\tchildren\tdepth\tcategories\n");
    for n in &snap.nodes {
        let parts: Vec<String> = n.parts.iter().map(|p| format!("{}|{}|{}", p.mult, p.filter, text(&p.values))).collect();
        let children: Vec<String> = n.children.iter().flatten().map(|c| c.to_string()).collect();
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            n.id,
            n.category,
            n.owner.unwrap_or(0),
            if n.invalid { 1 } else { 0 },
            text(&n.values),
            parts.join(";"),
            children.join(","),
            n.depth.unwrap_or(0),
            n.categories.unwrap_or(-1)
        ));
    }
    out
}

/// Writes [`format_capture`] to a file; -> nodes written
pub fn write_capture(snap: &Snapshot, path: &std::path::Path) -> std::io::Result<usize> {
    std::fs::write(path, format_capture(snap))?;
    Ok(snap.nodes.len())
}

/// The text of a node as read: its parts (multiplier, filter, content) and values. Two reads of a
/// node give the same text unless the game rebuilt it in between.
pub fn parts_key(n: &CaptureNode) -> String {
    let mut list: Vec<String> = n.parts.iter().map(|p| format!("{}|{}|{}", p.mult, p.filter, p.key)).collect();
    list.sort();
    format!("{}#{}", list.join(";"), n.key)
}

/// The parents of each node, from the snapshot's children: child id -> indices of its parents in
/// `snap.nodes`; and the number of children that are not in the snapshot
pub fn parents(snap: &Snapshot) -> (HashMap<u64, Vec<usize>>, usize) {
    let ids: HashSet<u64> = snap.nodes.iter().map(|n| n.id).collect();
    let mut parents: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut dead = 0;
    for (i, n) in snap.nodes.iter().enumerate() {
        for &c in n.children.iter().flatten() {
            if ids.contains(&c) {
                parents.entry(c).or_default().push(i);
            } else {
                dead += 1;
            }
        }
    }
    (parents, dead)
}

// the mirror --------------------------------------------------------------------------------------

/// How each part and edge was taken
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MirrorStats {
    pub nodes: u64,
    pub parts: u64,
    pub parent_parts: u64,
    pub local_parts: u64,
    pub unparted: u64,
    pub edges: u64,
    pub edges_without_part: u64,
    pub edges_guessed_filter: u64,
    pub dead_children: u64,
    pub by_content: u64,
    pub ambiguous: u64,
    pub stale_edges: u64,
}

/// What the mirror keeps per holder
#[derive(Clone, Debug, Default)]
pub struct HolderInfo {
    pub links_key: Option<String>,
    pub own_key: Option<String>,
    pub parts_key: Option<String>,
}

/// Counts of a compare, per category and in all
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    pub nodes: u64,
    pub values: u64,
    pub exact_nodes: u64,
    pub wrong: u64,
    pub missing: u64,
    pub extra: u64,
}

/// A compare's report: counts (missing: in the graph; extra: only in the graph), per category, and
/// samples of what differs
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub all: Counts,
    pub categories: OrderedMapReport,
    pub samples: Vec<String>,
    pub max_samples: usize,
}

/// (an ordered map that compares)
pub type OrderedMapReport = Vec<(String, Counts)>;

impl Report {
    pub fn new(max_samples: usize) -> Report {
        Report { max_samples, ..Default::default() }
    }
    fn cat(&mut self, name: &str) -> &mut Counts {
        let i = match self.categories.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                self.categories.push((name.to_string(), Counts::default()));
                self.categories.len() - 1
            }
        };
        &mut self.categories[i].1
    }
    fn sample(&mut self, text: String) {
        if self.samples.len() < self.max_samples {
            self.samples.push(text);
        }
    }
}

// a parent as matched: from the parents given, or from the content index
#[derive(Clone)]
struct Found {
    id: u64,
    category: String,
    values: Values,
    part: Option<usize>,
    count: Option<usize>,
}

/// An entry of the content index (a node of the snapshot built from)
#[derive(Clone, Debug)]
struct Indexed {
    id: u64,
    category: String,
    values: Values,
}

/// The game's nodes as a modifier tree
pub struct Mirror {
    pub tree: Tree,
    /// capture node id -> holder, in the order made
    pub holders: OrderedMap<u64, HolderId>,
    pub info: FxHashMap<HolderId, HolderInfo>,
    /// the links seen, by kind ("child<parent" categories): (filter, mult) -> count, in the order seen
    pub kinds: HashMap<String, Vec<((i64, i64), u64)>>,
    index: Option<HashMap<String, Vec<Indexed>>>,
    pub stats: MirrorStats,
    memo: FxHashMap<HolderId, Arc<Vec<TypeId>>>,
}

impl Mirror {
    /// an empty mirror; [`Mirror::build`] fills it from a snapshot, [`Mirror::assign`] keeps a node
    /// up to date from a fresh read of it
    pub fn new(g: Graph, defs: Definitions) -> Mirror {
        Mirror {
            tree: Tree::new(g, defs),
            holders: OrderedMap::new(),
            info: FxHashMap::default(),
            kinds: HashMap::new(),
            index: None,
            stats: MirrorStats::default(),
            memo: FxHashMap::default(),
        }
    }

    /// the holder of a node (made if new)
    pub fn holder(&mut self, n: &CaptureNode) -> HolderId {
        if let Some(&h) = self.holders.get(&n.id) {
            return h;
        }
        let h = self.tree.holder(&n.category, n.id);
        self.holders.insert(n.id, h);
        h
    }

    /// the holder of a node id
    pub fn find(&self, id: u64) -> Option<HolderId> {
        self.holders.get(&id).copied()
    }

    /// a holder and its links removed (a node unregistered: its object is gone). Its children lose
    /// their link to it: their next assign links them again, whatever their parents are then (a
    /// new node at the same index has the same id).
    pub fn destroy(&mut self, id: u64) {
        if let Some(h) = self.holders.remove(&id) {
            let children: Vec<HolderId> = self.tree.get_holder(h).unwrap().children.keys().copied().collect();
            for c in children {
                if let Some(i) = self.info.get_mut(&c) {
                    i.links_key = None;
                }
            }
            self.tree.destroy(h);
            self.info.remove(&h);
            self.memo.remove(&h);
        }
    }

    fn learn_kind(&mut self, child: &str, parent: &str, mult: i64, filter: i64) {
        let s = self.kinds.entry(format!("{}<{}", child, parent)).or_default();
        match s.iter_mut().find(|(k, _)| *k == (filter, mult)) {
            Some(e) => e.1 += 1,
            None => s.push(((filter, mult), 1)),
        }
    }

    // a link whose parent added nothing takes its kind's most common (filter, mult, known); ties:
    // the first seen
    fn learned(&self, child: &CaptureNode, parent_category: &str) -> (i64, i64, bool) {
        let mut best: Option<(i64, i64)> = None;
        let mut most = 0;
        if let Some(s) = self.kinds.get(&format!("{}<{}", child.category, parent_category)) {
            for &((f, m), c) in s {
                if c > most {
                    best = Some((f, m));
                    most = c;
                }
            }
        }
        match best {
            // a kind never seen with a part: most AddModifierNode calls pass no mask, and the
            // part's filter is then the child's own category filter (_Categories; in the 2210
            // capture 17 of the 22 kinds that have parts); the others are learned from their parts
            None => (child.categories.unwrap_or(-1), 100000, false),
            Some((f, m)) => (f, m, true),
        }
    }

    // which part of n is each parent's clone, and the parts used. parents: the nodes whose children
    // hold n; None: found by content (the index, READS)
    fn matching(&self, n: &CaptureNode, parents: Option<&[&CaptureNode]>) -> (Vec<Found>, Vec<bool>) {
        let mut found = Vec::new();
        let mut used = vec![false; n.parts.len()];
        match parents {
            Some(list) => {
                for p in list {
                    let mut j = None;
                    if !p.key.is_empty() {
                        j = n.parts.iter().enumerate().position(|(k, part)| !used[k] && part.key == p.key);
                    }
                    if let Some(j) = j {
                        used[j] = true;
                    }
                    found.push(Found { id: p.id, category: p.category.clone(), values: p.values.clone(), part: j, count: None });
                }
            }
            None => {
                for (j, part) in n.parts.iter().enumerate() {
                    let mut pick: Option<&Indexed> = None;
                    let mut count = 0;
                    if let Some(list) = self.index.as_ref().and_then(|ix| ix.get(&part.key)) {
                        for c in list {
                            if c.id != n.id && reads(&n.category, &c.category) {
                                count += 1;
                                pick = pick.or(Some(c));
                            }
                        }
                    }
                    if let Some(c) = pick {
                        used[j] = true;
                        found.push(Found {
                            id: c.id,
                            category: c.category.clone(),
                            values: c.values.clone(),
                            part: Some(j),
                            count: Some(count),
                        });
                    }
                }
            }
        }
        (found, used)
    }

    /// the kinds of n's links that have a part ([`Mirror::build`] does it for every node before
    /// assigning any)
    pub fn learn(&mut self, n: &CaptureNode, parents: Option<&[&CaptureNode]>) {
        let (found, _) = self.matching(n, parents);
        for f in found {
            if let Some(j) = f.part {
                let part = &n.parts[j];
                self.learn_kind(&n.category, &f.category, part.mult, part.filter);
            }
        }
    }

    /// The holder of n made to read what the game's node does, from a fresh read of it (values,
    /// parts) and its parents (the nodes whose children hold it, read as well; None: by content):
    /// links for the parents, with the multiplier and filter of the part that is their clone (or of
    /// their kind, when they added nothing), and the other parts as its own sources. Nothing changes
    /// in the graph if neither did. -> (own parts changed, links changed)
    pub fn assign(&mut self, n: &CaptureNode, parents: Option<&[&CaptureNode]>) -> (bool, bool) {
        let h = self.holder(n);
        let (found, used) = self.matching(n, parents);
        let mut links: Vec<(u64, i64, i64)> = Vec::new();
        let mut keys: Vec<String> = Vec::new();
        for f in &found {
            let (mult, filter);
            let mut keep = true;
            if let Some(j) = f.part {
                mult = n.parts[j].mult;
                filter = n.parts[j].filter;
                self.stats.parent_parts += 1;
                if let Some(c) = f.count {
                    self.stats.by_content += 1;
                    if c > 1 {
                        self.stats.ambiguous += 1;
                    }
                }
            } else {
                let (fl, m, known) = self.learned(n, &f.category);
                filter = fl;
                mult = m;
                // a parent that would have added something has no part: the edge is stale (the
                // game drops a child from _ChildNodes only when that parent invalidates it; a
                // child invalidated otherwise, a ship moved to another fleet, stays listed)
                for (t, v) in &f.values {
                    if *v != 0 && passes(&mut self.tree.defs, t, filter) {
                        keep = false;
                        break;
                    }
                }
                if !keep {
                    self.stats.stale_edges += 1;
                } else {
                    self.stats.edges_without_part += 1;
                    if !known {
                        self.stats.edges_guessed_filter += 1;
                    }
                }
            }
            if keep {
                links.push((f.id, mult, filter));
                keys.push(format!("{}|{}|{}", f.id, mult, filter));
            }
        }
        keys.sort();
        let links_key = keys.join(";");
        let mut own: Vec<&Part> = Vec::new();
        let mut own_keys: Vec<String> = Vec::new();
        for (j, part) in n.parts.iter().enumerate() {
            if !used[j] {
                own.push(part);
                own_keys.push(format!("{}|{}|{}", part.mult, part.filter, part.key));
                self.stats.local_parts += 1;
            }
        }
        let unparted = n.parts.is_empty() && !n.key.is_empty();
        if unparted {
            // values set outside AddModifier (the Federation node's)
            own_keys = vec![format!("values|{}", n.key)];
            self.stats.unparted += 1;
        }
        own_keys.sort();
        let own_key = own_keys.join(";");

        let info = self.info.entry(h).or_default().clone();
        let links_changed = info.links_key.as_deref() != Some(links_key.as_str());
        if links_changed {
            let mut old: Vec<HolderId> = Vec::new();
            for l in &self.tree.get_holder(h).unwrap().parents {
                if !old.contains(&l.parent) {
                    old.push(l.parent);
                }
            }
            for parent in old {
                self.tree.unlink(h, parent);
            }
            for &(id, mult, filter) in &links {
                if let Some(&parent) = self.holders.get(&id) {
                    self.tree.link_fixed(h, parent, Some(mult as f64), Some(filter));
                    self.stats.edges += 1;
                }
            }
            self.info.get_mut(&h).unwrap().links_key = Some(links_key);
        }
        let own_changed = info.own_key.as_deref() != Some(own_key.as_str());
        if own_changed {
            let names: Vec<String> = self.tree.get_holder(h).unwrap().sources.keys().cloned().collect();
            for name in names {
                self.tree.remove(h, &name);
            }
            for (j, part) in own.iter().enumerate() {
                let mut values: Vec<(TypeId, f64)> = Vec::new();
                for (t, v) in &part.values {
                    if passes(&mut self.tree.defs, t, part.filter) {
                        let id = self.tree.defs.id(Ty::Name(t));
                        values.push((id, fixed_scale(*v as f64, part.mult as f64)));
                    }
                }
                self.tree.add_ids(h, &format!("part{}", j + 1), &values);
            }
            if unparted {
                let values: Vec<(Ty, f64)> = n.values.iter().map(|(t, v)| (Ty::Name(t), *v as f64)).collect();
                self.tree.add(h, "values", &values);
            }
            self.info.get_mut(&h).unwrap().own_key = Some(own_key);
        }
        self.info.get_mut(&h).unwrap().parts_key = Some(parts_key(n));
        (own_changed, links_changed)
    }

    /// every type a holder can have: its own and its parents' that pass the link (memoized until
    /// [`Mirror::forget_types`])
    pub fn types(&mut self, h: HolderId) -> Arc<Vec<TypeId>> {
        if let Some(t) = self.memo.get(&h) {
            return t.clone();
        }
        let holder = self.tree.get_holder(h).unwrap();
        let mut seen: HashSet<TypeId> = HashSet::new();
        let mut list: Vec<TypeId> = Vec::new();
        for (&ty, &v) in holder.values.iter() {
            if v != 0.0 && seen.insert(ty) {
                list.push(ty);
            }
        }
        let links: Vec<(HolderId, i64)> = holder.parents.iter().map(|l| (l.parent, l.mask)).collect();
        // (insert a placeholder against cycles, as the Lua's memo does before recursing)
        self.memo.insert(h, Arc::new(Vec::new()));
        for (p, mask) in links {
            for &ty in self.types(p).iter() {
                if (mask == ALL || self.tree.defs.cats(ty) & (mask as i32) != 0) && seen.insert(ty) {
                    list.push(ty);
                }
            }
        }
        list.sort_unstable();
        let t = Arc::new(list);
        self.memo.insert(h, t.clone());
        t
    }

    pub fn forget_types(&mut self) {
        self.memo.clear();
    }

    /// every (holder, type) that can be non-zero, as the game holds every value of every node;
    /// -> nodes made
    pub fn materialize(&mut self) -> usize {
        let mut made = 0;
        let hs: Vec<HolderId> = self.holders.values().copied().collect();
        for h in hs {
            for &ty in self.types(h).iter() {
                if self.tree.get_holder(h).unwrap().nodes.get(&ty).is_none() {
                    made += 1;
                }
                self.tree.node(h, Ty::Id(ty));
            }
        }
        made
    }

    /// the non-zero values of a node, from the graph
    pub fn values(&mut self, id: u64) -> Vec<(String, f64)> {
        let Some(h) = self.find(id) else { return Vec::new() };
        let mut out = Vec::new();
        for &ty in self.types(h).iter() {
            let v = self.tree.get(h, Ty::Id(ty));
            if v != 0.0 {
                out.push((self.tree.defs.name(ty).unwrap_or("").to_string(), v));
            }
        }
        out
    }

    /// one node of a snapshot against the graph (counts into report); -> how many values differ
    pub fn compare_node(&mut self, n: &CaptureNode, report: &mut Report) -> u64 {
        let owner = n.owner.map(|o| o.to_string()).unwrap_or_else(|| "nil".to_string());
        report.cat(&n.category).nodes += 1;
        report.all.nodes += 1;
        let mut bad = 0;
        match self.find(n.id) {
            None => {
                bad = 1;
                report.cat(&n.category).missing += 1;
                report.all.missing += 1;
                report.sample(format!("{} {} (owner {}): no holder", n.category, n.id, owner));
            }
            Some(h) => {
                let mut seen_t: HashSet<TypeId> = HashSet::new();
                for (name, want) in &n.values {
                    let ty = self.tree.defs.id(Ty::Name(name));
                    seen_t.insert(ty);
                    let got = self.tree.get(h, Ty::Id(ty));
                    report.cat(&n.category).values += 1;
                    report.all.values += 1;
                    if got != *want as f64 {
                        bad += 1;
                        if got == 0.0 {
                            report.cat(&n.category).missing += 1;
                            report.all.missing += 1;
                        } else {
                            report.cat(&n.category).wrong += 1;
                            report.all.wrong += 1;
                        }
                        report.sample(format!(
                            "{} {} (owner {}) {}: game {}, graph {}",
                            n.category, n.id, owner, name, want, got as i64
                        ));
                    }
                }
                for &ty in self.types(h).iter() {
                    if !seen_t.contains(&ty) {
                        let got = self.tree.get(h, Ty::Id(ty));
                        if got != 0.0 {
                            bad += 1;
                            report.cat(&n.category).extra += 1;
                            report.all.extra += 1;
                            let name = self.tree.defs.name(ty).unwrap_or("nil").to_string();
                            report.sample(format!(
                                "{} {} (owner {}) {}: game none, graph {}",
                                n.category, n.id, owner, name, got as i64
                            ));
                        }
                    }
                }
            }
        }
        if bad == 0 {
            report.cat(&n.category).exact_nodes += 1;
            report.all.exact_nodes += 1;
        }
        bad
    }

    /// every value of every node of a snapshot against the graph's
    pub fn compare(&mut self, snap: &Snapshot) -> Report {
        let mut report = Report::new(20);
        for n in &snap.nodes {
            self.compare_node(n, &mut report);
        }
        report
    }

    /// the nodes below a node (the game rebuilds all of them when it is invalidated with an
    /// all-pass mask), as a count
    pub fn descendants(&self, id: u64) -> usize {
        let Some(h) = self.find(id) else { return 0 };
        let mut seen: HashSet<HolderId> = HashSet::new();
        let mut stack = vec![h];
        let mut count = 0;
        while let Some(x) = stack.pop() {
            for &c in self.tree.get_holder(x).unwrap().children.keys() {
                if seen.insert(c) {
                    count += 1;
                    stack.push(c);
                }
            }
        }
        count
    }

    /// A holder per node, links for its parents, its own parts as sources. `stats` says how each
    /// part and edge was taken.
    pub fn build(g: Graph, defs: Definitions, snap: &Snapshot) -> Mirror {
        let mut m = Mirror::new(g, defs);
        for n in &snap.nodes {
            m.holder(n);
            m.stats.nodes += 1;
            m.stats.parts += n.parts.len() as u64;
        }
        let mut by_child: Option<HashMap<u64, Vec<usize>>> = None;
        if snap.has_children {
            let (p, dead) = parents(snap);
            m.stats.dead_children = dead as u64;
            by_child = Some(p);
        } else {
            let mut index: HashMap<String, Vec<Indexed>> = HashMap::new();
            for n in &snap.nodes {
                if !n.key.is_empty() {
                    index.entry(n.key.clone()).or_default().push(Indexed {
                        id: n.id,
                        category: n.category.clone(),
                        values: n.values.clone(),
                    });
                }
            }
            m.index = Some(index);
        }
        let parents_of = |n: &CaptureNode| -> Option<Vec<&CaptureNode>> {
            by_child.as_ref().map(|p| p.get(&n.id).map(|l| l.iter().map(|&i| &snap.nodes[i]).collect()).unwrap_or_default())
        };
        // the kinds of the links first, for the parents that added nothing
        for n in &snap.nodes {
            let ps = parents_of(n);
            m.learn(n, ps.as_deref());
        }
        for n in &snap.nodes {
            let ps = parents_of(n);
            m.assign(n, ps.as_deref());
        }
        m
    }
}

/// A report as text
pub fn format_report(r: &Report) -> String {
    let a = &r.all;
    let mut lines = vec![format!(
        "{} nodes, {} of them exact; {} values: {} wrong, {} missing in the graph, {} only in the graph",
        a.nodes, a.exact_nodes, a.values, a.wrong, a.missing, a.extra
    )];
    let mut cats: Vec<&(String, Counts)> = r.categories.iter().collect();
    cats.sort_by(|x, y| y.1.nodes.cmp(&x.1.nodes));
    for (name, c) in cats {
        lines.push(format!(
            "  {:<26} {:>6} nodes {:>6} exact {:>7} values {:>5} wrong {:>5} missing {:>5} extra",
            name, c.nodes, c.exact_nodes, c.values, c.wrong, c.missing, c.extra
        ));
    }
    for s in &r.samples {
        lines.push(format!("  {}", s));
    }
    lines.join("\n")
}

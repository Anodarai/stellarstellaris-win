//! The galaxy's partitions and its hyperlanes (`sim/lua/engine/newgame/lanes.lua`):
//! PartitionGalaxyForEmpires (GOG 0x980e90) and GenerateHyperlanes (0x97a7e0 -> 0x8854a0).
//! docs/newgame.md, 5.6 and 5.7. The Lua's numbers, operations and draws in the Lua's order.

use crate::fixed;
use crate::luasort;
use crate::rng::{self, Draw, Stream};
use crate::triangle;

/// A system as the partitioner and the hyperlanes see it. Its id is its index.
#[derive(Clone, Debug)]
pub struct Sys {
    pub x: f64,
    pub y: f64,
    /// -1 for none
    pub arm: f64,
    pub neighbors: Vec<usize>,
    pub partition: Option<usize>,
}

impl Default for Sys {
    fn default() -> Sys {
        Sys { x: 0.0, y: 0.0, arm: -1.0, neighbors: Vec::new(), partition: None }
    }
}

/// `home_system_partitions` / `open_space_partitions` of the setup scenario.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub depth_first: bool,
    pub breadth_first: bool,
    pub min_systems: f64,
    pub max_systems: f64,
    pub min_bridges: f64,
    pub max_bridges: f64,
}

/// A partition (`game.partitions[i]`).
#[derive(Clone, Debug)]
pub struct Partition {
    pub id: usize,
    pub seed: usize,
    pub systems: Vec<usize>,
    pub desired: f64,
    pub desired_bridges: f64,
    pub bridges: f64,
    pub arm: f64,
    pub neighbors: Vec<usize>,
    pub home: bool,
}

fn d2(a: &Sys, b: &Sys) -> f64 {
    let (dx, dy) = (a.x - b.x, a.y - b.y);
    dx * dx + dy * dy
}

/// Half away from zero.
fn round(v: f64) -> f64 {
    if v >= 0.0 {
        (v + 0.5).floor()
    } else {
        -(-v + 0.5).floor()
    }
}

struct Partitioner<'a> {
    systems: &'a [Sys],
    maxd2: f64,
    parts: Vec<Partition>,
    status: Vec<Option<usize>>,
    visited: Vec<bool>,
}

impl Partitioner<'_> {
    fn new_partition(&mut self, seed: usize, s: &Settings, density: f64, home: bool, r: &mut dyn Draw) -> usize {
        let mut desired = s.min_systems;
        if s.max_systems > s.min_systems {
            desired = s.min_systems + r.below(s.max_systems - s.min_systems);
        }
        let br = round(s.max_bridges * density) - s.min_bridges;
        let mut bridges = s.min_bridges;
        if br > 0.0 {
            bridges += r.below(br + 1.0);
        }
        let id = self.parts.len();
        self.parts.push(Partition {
            id,
            seed,
            systems: vec![seed],
            desired,
            desired_bridges: bridges,
            bridges: 0.0,
            arm: self.systems[seed].arm,
            neighbors: Vec::new(),
            home,
        });
        self.status[seed] = Some(id);
        id
    }

    fn reset_visited(&mut self, seed: usize) {
        self.visited.iter_mut().for_each(|v| *v = false);
        self.visited[seed] = true;
    }

    /// AddRandomNeighborSystemsToPartition: returns the count not added.
    fn add_random(&mut self, p: usize, sys: usize, mut count: f64, r: &mut dyn Draw) -> f64 {
        let systems = self.systems;
        let parm = self.parts[p].arm;
        let mut cand: Vec<usize> = Vec::new();
        for &nid in &systems[sys].neighbors {
            let t = &systems[nid];
            let st = self.status[nid];
            if (st.is_none() || st == Some(p)) && !self.visited[nid] && t.arm == parm && d2(t, &systems[sys]) <= self.maxd2 {
                cand.push(nid);
            }
        }
        let mut m = cand.len();
        while count > 0.0 && m > 0 {
            let k = r.below(m as f64) as usize;
            let c = cand[k];
            if self.status[c] != Some(p) {
                self.status[c] = Some(p);
                self.parts[p].systems.push(c);
                count -= 1.0;
            }
            cand.swap(k, m - 1);
            m -= 1;
        }
        if count == 0.0 || cand.is_empty() {
            return count;
        }
        let (mut n, mut i) = (cand.len(), 0usize);
        while count > 0.0 {
            let c = cand[i];
            self.visited[c] = true;
            if self.add_random(p, c, 1.0, r) == 1.0 {
                cand.swap_remove(i);
                n -= 1;
            } else {
                count -= 1.0;
            }
            if n == 0 {
                break;
            }
            i = (i + 1) % n;
        }
        count
    }

    fn breadth_first(&mut self, list: &mut Vec<usize>, r: &mut dyn Draw) {
        while !list.is_empty() {
            let mut idx = list.len();
            while idx >= 1 {
                let p = list[idx - 1];
                let mut done = self.parts[p].systems.len() as f64 >= self.parts[p].desired;
                if !done {
                    let seed = self.parts[p].seed;
                    self.reset_visited(seed);
                    done = self.add_random(p, seed, 1.0, r) == 1.0;
                }
                if done {
                    let last = list.len() - 1;
                    list[idx - 1] = list[last];
                    list.pop();
                }
                idx -= 1;
            }
        }
    }
}

fn remove_all(list: &mut Vec<usize>, x: usize) {
    let mut i = 0;
    while i < list.len() {
        if list[i] == x {
            list.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

/// What [`partition`] makes: the partitions and each system's partition.
pub struct Partitions {
    pub parts: Vec<Partition>,
    pub status: Vec<Option<usize>>,
}

/// PartitionGalaxyForEmpires (`lanes.partition`).
pub fn partition(
    systems: &[Sys],
    home_systems: &[usize],
    home: &Settings,
    open: &Settings,
    max_hyperlane_distance: f64,
    density: f64,
    r: &mut dyn Draw,
) -> Partitions {
    let n = systems.len();
    let mut pt = Partitioner {
        systems,
        maxd2: max_hyperlane_distance * max_hyperlane_distance,
        parts: Vec::new(),
        status: vec![None; n],
        visited: vec![false; n],
    };
    let mut active = Vec::new();
    for &s in home_systems {
        if pt.status[s].is_none() {
            let p = pt.new_partition(s, home, density, true, r);
            if home.depth_first {
                pt.reset_visited(s);
                let desired = pt.parts[p].desired;
                pt.add_random(p, s, desired, r);
            } else {
                active.push(p);
            }
        }
    }
    pt.breadth_first(&mut active, r);
    let mut open_active = Vec::new();
    for s in 0..n {
        if pt.status[s].is_none() {
            let p = pt.new_partition(s, open, density, false, r);
            if open.breadth_first {
                open_active.push(p);
            } else {
                pt.reset_visited(s);
                let desired = pt.parts[p].desired;
                pt.add_random(p, s, desired, r);
            }
        }
    }
    pt.breadth_first(&mut open_active, r);
    let Partitioner { mut parts, mut status, .. } = pt;
    // BuildNeighbors
    for p in 0..parts.len() {
        let mut neighbors = std::mem::take(&mut parts[p].neighbors);
        for &sid in &parts[p].systems {
            for &nid in &systems[sid].neighbors {
                let q = status[nid].expect("every system in a partition");
                if q != p && !neighbors.contains(&q) {
                    neighbors.push(q);
                }
            }
        }
        parts[p].neighbors = neighbors;
    }
    // MergeNeighborPartitions
    let big = 281_474_976_710_655.0 / fixed::ONE;
    for p in 0..parts.len() {
        let n = parts[p].systems.len() as f64;
        let desired = parts[p].desired;
        let small = n > 0.0 && desired != 0.0 && (n * fixed::ONE / desired).floor() <= 60_000.0;
        if !small {
            continue;
        }
        let mut best: Option<usize> = None;
        let mut bestv = 0.0;
        for &qid in &parts[p].neighbors {
            let q = &parts[qid];
            if q.desired != 0.0 {
                let mut m = big;
                for &a in &q.systems {
                    for &b in &parts[p].systems {
                        let (sa, sb) = (&systems[a], &systems[b]);
                        m = m.min(fixed::dist2(sa.x, sa.y, sb.x, sb.y));
                    }
                }
                let mut v = fixed::sqrt(m) + ((q.systems.len() as f64 + n) / q.desired).floor();
                if q.arm != parts[p].arm {
                    v += 1000.0;
                }
                if best.is_none() || v < bestv {
                    best = Some(qid);
                    bestv = v;
                }
            }
        }
        if let Some(q) = best {
            let pn = parts[p].neighbors.clone();
            for nid in pn {
                if nid != q {
                    if !parts[q].neighbors.contains(&nid) {
                        parts[q].neighbors.push(nid);
                        parts[nid].neighbors.push(q);
                    }
                    remove_all(&mut parts[nid].neighbors, p);
                }
            }
            remove_all(&mut parts[q].neighbors, p);
            for &sid in &parts[p].systems {
                status[sid] = Some(q);
            }
            parts[q].desired_bridges = parts[q].desired_bridges.max(parts[p].desired_bridges);
            let moved = std::mem::take(&mut parts[p].systems);
            parts[q].systems.extend(moved);
            parts[p].desired = 0.0;
        }
    }
    Partitions { parts, status }
}

#[derive(Clone, Debug)]
struct Edge {
    p0: i64,
    p1: i64,
    d: f64,
    order: usize,
    pa: Option<usize>,
    pb: Option<usize>,
}

/// Sorted descending by (length, p0, p1), stably (SHyperlaneEdgeComp), with `table.sort`.
fn sort_desc(list: &mut [Edge]) {
    for (i, e) in list.iter_mut().enumerate() {
        e.order = i + 1;
    }
    luasort::sort_by(list, |a, b| {
        if a.d != b.d {
            return a.d > b.d;
        }
        if a.p0 != b.p0 {
            return a.p0 > b.p0;
        }
        if a.p1 != b.p1 {
            return a.p1 > b.p1;
        }
        a.order < b.order
    })
    .expect("a strict order");
}

type Adj = Vec<Vec<(usize, f64)>>;

fn adjacency(n: usize, lists: &[&[Edge]]) -> Adj {
    let mut adj = vec![Vec::new(); n];
    for list in lists {
        for e in list.iter() {
            if e.p0 >= 0 {
                adj[e.p0 as usize].push((e.p1 as usize, e.d));
                adj[e.p1 as usize].push((e.p0 as usize, e.d));
            }
        }
    }
    adj
}

fn unlink(adj: &mut Adj, a: usize, b: usize) {
    let l = &mut adj[a];
    if let Some(i) = l.iter().position(|x| x.0 == b) {
        l.swap_remove(i);
    }
}

/// RemoveIfExceedsEdgeLimit
fn limit_edges(list: &mut [Edge], adj: &mut Adj, removed: &mut Vec<Edge>, limit: f64) {
    for e in list.iter_mut() {
        if e.p0 >= 0 && adj[e.p0 as usize].len() as f64 >= limit && adj[e.p1 as usize].len() as f64 >= limit {
            removed.push(Edge { pa: None, pb: None, ..e.clone() });
            unlink(adj, e.p0 as usize, e.p1 as usize);
            unlink(adj, e.p1 as usize, e.p0 as usize);
            e.p0 = -1;
        }
    }
}

/// ReAddRemovedEdgeIfNeeded: returns the count re-added.
fn re_add(removed: &mut [Edge], adj: &mut Adj, list: &mut Vec<Edge>, maxd: f64) -> usize {
    let n = adj.len();
    let mut readded = 0;
    for i in (0..removed.len()).rev() {
        let (p0, p1, d) = (removed[i].p0 as usize, removed[i].p1 as usize, removed[i].d);
        let mut dist: Vec<Option<f64>> = vec![None; n];
        let mut prev: Vec<Option<usize>> = vec![None; n];
        dist[p1] = Some(0.0);
        let mut queue = vec![p1];
        let mut qi = 0;
        let mut reached = false;
        while qi < queue.len() && !reached {
            let v = queue[qi];
            qi += 1;
            let dv = dist[v].expect("a queued system has a distance");
            for &(w, wgt) in &adj[v] {
                if dist[w].is_none_or(|dw| dw > dv + wgt) {
                    dist[w] = Some(dv + wgt);
                    prev[w] = Some(v);
                    queue.push(w);
                    if w == p0 {
                        reached = true;
                        break;
                    }
                }
            }
        }
        let mut again = !reached;
        if reached && d <= maxd {
            let (mut hops, mut v) = (0, Some(p0));
            while v.is_some_and(|x| x != p1) && hops < 1000 {
                v = prev[v.unwrap()];
                hops += 1;
            }
            again = hops > 20;
        }
        if again {
            list.push(Edge { p0: p0 as i64, p1: p1 as i64, d, order: 0, pa: None, pb: None });
            adj[p0].push((p1, d));
            adj[p1].push((p0, d));
            removed[i].p0 = -1;
            readded += 1;
        }
    }
    readded
}

/// A lane as `lanes.add` makes it, both ways.
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub a: usize,
    pub b: usize,
    pub length: f64,
    pub bridge: bool,
}

/// What [`hyperlanes`] makes: the lanes in the order they are added, and the step's summary.
pub struct Hyperlanes {
    pub lanes: Vec<Lane>,
    pub stats: Option<String>,
}

/// GenerateHyperlanes (`lanes.hyperlanes`). `parts` are the partitions (their `bridges` counted
/// here); `global` is the game's global stream (two draws: the sub-streams' seeds).
pub fn hyperlanes(
    systems: &[Sys],
    parts: &mut [Partition],
    max_hyperlane_distance: f64,
    density: f64,
    max_density: f64,
    global: &mut dyn Draw,
) -> Hyperlanes {
    let maxd = max_hyperlane_distance;
    let n = systems.len();
    let mut lanes = Vec::new();
    if n < 3 {
        if n == 2 {
            lanes.push(Lane { a: 0, b: 1, length: d2(&systems[0], &systems[1]).sqrt(), bridge: false });
        }
        return Hyperlanes { lanes, stats: None };
    }
    let mut xs = Vec::with_capacity(n);
    let mut ys = Vec::with_capacity(n);
    let (mut minr2, mut maxr2) = (f64::INFINITY, 0.0f64);
    for s in systems {
        xs.push(fixed::trunc(s.x));
        ys.push(fixed::trunc(s.y));
        let r2 = s.x * s.x + s.y * s.y;
        minr2 = minr2.min(r2);
        maxr2 = maxr2.max(r2);
    }
    let mut islands: Vec<Edge> = Vec::new();
    let mut bridges: Vec<Edge> = Vec::new();
    for (ia, ib) in triangle::edges(&xs, &ys) {
        let (a, b) = (&systems[ia - 1], &systems[ib - 1]);
        let (mx, my) = ((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
        let m2 = mx * mx + my * my;
        if !(minr2 > 0.0 && (m2 <= minr2 || m2 >= maxr2)) {
            let mut edge = Edge { p0: (ia - 1) as i64, p1: (ib - 1) as i64, d: d2(a, b).sqrt().floor(), order: 0, pa: None, pb: None };
            if a.partition == b.partition {
                islands.push(edge);
            } else {
                edge.pa = a.partition.filter(|&p| p < parts.len());
                edge.pb = b.partition.filter(|&p| p < parts.len());
                if let Some(p) = edge.pa {
                    parts[p].bridges += 1.0;
                }
                if let Some(p) = edge.pb {
                    parts[p].bridges += 1.0;
                }
                bridges.push(edge);
            }
        }
    }
    let limit = if density > 1.0 { round(4.0 * density) } else { 4.0 };

    // ReduceHyperlaneIslandEdges
    sort_desc(&mut islands);
    let mut to_remove = 0.0;
    if density > 0.0 {
        to_remove = (islands.len() as f64 * 0.15 / density).floor();
    }
    let mut removed: Vec<Edge> = Vec::new();
    let mut k = 0usize;
    for e in islands.iter_mut() {
        if e.d > maxd {
            removed.push(e.clone());
            e.p0 = -1;
            k += 1;
        }
    }
    let mut r1 = sub_stream(global);
    let mut cand: Vec<usize> = (k..islands.len()).filter(|&i| islands[i].p0 != -1).collect();
    let take = (to_remove - k as f64).min(cand.len() as f64);
    let mut t = 1.0;
    while t <= take {
        let j = r1.below(cand.len() as f64) as usize;
        let i = cand[j];
        cand.swap_remove(j);
        removed.push(islands[i].clone());
        islands[i].p0 = -1;
        t += 1.0;
    }
    sort_desc(&mut removed);
    let mut adj = adjacency(n, &[&islands]);
    if density < max_density {
        limit_edges(&mut islands, &mut adj, &mut removed, limit);
    }
    let readded_islands = re_add(&mut removed, &mut adj, &mut islands, maxd);
    for e in &islands {
        if e.p0 >= 0 {
            lanes.push(Lane { a: e.p0 as usize, b: e.p1 as usize, length: e.d, bridge: false });
        }
    }

    // ReduceHyperlaneBridgeEdges
    sort_desc(&mut bridges);
    let mut r2s = sub_stream(global);
    let mut removed_b: Vec<Edge> = Vec::new();
    let mut bcand: Vec<usize> = (0..bridges.len()).collect();
    for _ in 0..bridges.len() {
        let j = r2s.below(bcand.len() as f64) as usize;
        let i = bcand[j];
        bcand.swap_remove(j);
        let e = &bridges[i];
        let thin = match (e.pa, e.pb) {
            (Some(a), Some(b)) => {
                parts[a].bridges > parts[a].desired_bridges && parts[b].bridges > parts[b].desired_bridges && density < max_density
            }
            _ => false,
        };
        if thin || e.d > maxd {
            removed_b.push(e.clone());
            if let Some(a) = e.pa {
                parts[a].bridges -= 1.0;
            }
            if let Some(b) = e.pb {
                parts[b].bridges -= 1.0;
            }
            bridges[i].p0 = -1;
        }
    }
    sort_desc(&mut removed_b);
    let mut badj = adjacency(n, &[&bridges, &islands]);
    if density < max_density {
        limit_edges(&mut bridges, &mut badj, &mut removed_b, limit);
    }
    let readded_bridges = re_add(&mut removed_b, &mut badj, &mut bridges, maxd);
    for e in &bridges {
        if e.p0 >= 0 {
            lanes.push(Lane { a: e.p0 as usize, b: e.p1 as usize, length: e.d, bridge: true });
        }
    }
    let (ni, nb) = (islands.len() - readded_islands, bridges.len() - readded_bridges);
    let stats = format!(
        "{} Delaunay edges ({} islands, {} bridges); {} and {} removed, {} and {} re-added",
        ni + nb,
        ni,
        nb,
        removed.len(),
        removed_b.len(),
        readded_islands,
        readded_bridges
    );
    Hyperlanes { lanes, stats: Some(stats) }
}

/// A sub-stream seeded from one draw of the global stream (0x884651).
fn sub_stream(global: &mut dyn Draw) -> Stream {
    let g = global.int();
    Stream::new(rng::noise32(rng::lua_mod(g, 4_294_967_296.0) as u64 as u32, rng::SEED_SALT), 0)
}

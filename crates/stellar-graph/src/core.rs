//! The standing dependency graph (`graph/core.lua`): numbers, formulas over them, cached values,
//! lazy chunked invalidation, deadline classes and incremental topological levels.
//!
//! A node is a value. An input node is set from outside (a modifier's local sum, a job's base
//! output, a stockpile); every other node is a formula over the nodes linked into it:
//!
//! ```text
//!   sum      base + sum(coef * x)               (kept up to date with deltas, see below)
//!   clamp    min(max(base + sum(coef * x), lo), hi)
//!   product  base * prod(coef * x)
//!   min/max  min/max(base, coef * x, ...)
//!   func     f(g, node), any function of the inputs (it must not change the graph)
//! ```
//!
//! Every value is cached. Nothing is computed when something changes:
//!
//! * [`Graph::set`] is O(1): it records the input in the frontier.
//! * [`Graph::mark`] processes the frontier in chunks: it gives each input's change to its direct
//!   dependents (a delta for sums) and marks everything downstream dirty, once (a dirty node is not
//!   visited again until it is computed). Marking is pessimistic; computing is exact.
//! * Dirty nodes wait in buckets by deadline class and level: that is the list of pending
//!   invalidations ([`Graph::pending`]) at the end of a tick.
//! * [`Graph::run`] computes up to `budget` dirty nodes needed by a class, lowest level first, so
//!   that inputs are always computed before the nodes that read them. A node whose inputs did not
//!   actually change is only unmarked (early cutoff). A sum whose inputs changed takes the
//!   accumulated delta, O(1) whatever its number of inputs, with a full recompute every
//!   [`DELTA_LIMIT`] updates against rounding drift.
//! * [`Graph::get`] is always exact: it finishes marking if needed, then computes the dirty part of
//!   the node's inputs (and only that) in level order. A clean node costs a lookup.
//!
//! Deadline classes, most urgent first: FRAME (the UI shows it this frame), TICK (the simulation
//! reads it at the next tick), DAY (the daily update), MONTH (the monthly update) and READ (only when
//! read). A node's need is the most urgent class of itself and everything that reads it, kept up to
//! date as classes and edges change, so a node needed by a FRAME node is a FRAME node too.
//! [`crate::schedule`] spreads the work over frames by these deadlines.
//!
//! The order is a level per node: inputs have a lower level than the nodes that read them. Linking
//! raises the levels that need it (and refuses a cycle); levels never go down, which keeps them a
//! valid order. Nodes and edges live in flat arrays; each node's inputs and dependents are blocks
//! of these arrays with back-pointers, so an edge is removed in O(1) once found.
//!
//! ```
//! use stellar_graph::core::{Graph, TICK};
//! let mut g = Graph::new();
//! let (a, b) = (g.input(2.0), g.input(3.0));
//! let s = g.sum(1.0); // s = 1 + 2a + b
//! g.link(a, s, 2.0).unwrap();
//! g.link(b, s, 1.0).unwrap();
//! assert_eq!(g.get(s), 8.0);
//! g.set(a, 5.0).unwrap(); // O(1), nothing computed
//! g.set_class(s, TICK).unwrap();
//! g.mark(u64::MAX); // the end of the tick: the pending list is complete
//! assert_eq!(g.pending().total, 1);
//! g.run(TICK, 100);
//! assert_eq!(g.peek(s), 14.0);
//! ```
//!
//! Every value is computed with the Lua's operations in the Lua's order (the same deltas
//! accumulated in the same order, the same full recomputes, the same order of nodes of one level,
//! `table.sort` included: [`crate::luasort`]), so the values are the Lua's bit for bit.
//!
//! Node ids are integers from 1. A graph is owned by one thread at a time and must not be changed
//! from inside a func node; `&Graph` may be shared for reading clean values ([`Graph::peek`]).

use std::fmt;
use std::sync::Arc;

use crate::buffer;
use crate::luasort;
use crate::slice::{self, YieldHook};

/// A node id (from 1; 0 is never a node)
pub type NodeId = u32;

/// A node's operation
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    Input = 0,
    Sum = 1,
    Product = 2,
    Min = 3,
    Max = 4,
    Clamp = 5,
    Func = 6,
}

impl Op {
    pub const NAMES: [&'static str; 7] = ["input", "sum", "product", "min", "max", "clamp", "func"];

    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }

    fn from_u8(x: u8) -> Op {
        match x {
            0 => Op::Input,
            1 => Op::Sum,
            2 => Op::Product,
            3 => Op::Min,
            4 => Op::Max,
            5 => Op::Clamp,
            _ => Op::Func,
        }
    }

    /// the base a formula starts from when none is given
    pub fn default_base(self) -> f64 {
        match self {
            Op::Product => 1.0,
            Op::Min => f64::INFINITY,
            Op::Max => f64::NEG_INFINITY,
            _ => 0.0,
        }
    }
}

const INPUT: u8 = Op::Input as u8;
const SUM: u8 = Op::Sum as u8;
const PRODUCT: u8 = Op::Product as u8;
const MIN: u8 = Op::Min as u8;
const MAX: u8 = Op::Max as u8;
const CLAMP: u8 = Op::Clamp as u8;
const FUNC: u8 = Op::Func as u8;

/// A deadline class (1..=5), most urgent first
pub type Class = u8;
pub const FRAME: Class = 1;
pub const TICK: Class = 2;
pub const DAY: Class = 3;
pub const MONTH: Class = 4;
pub const READ: Class = 5;
pub const NCLASS: usize = 5;
pub const CLASS_NAMES: [&str; NCLASS] = ["frame", "tick", "day", "month", "read"];

// node flags
const DIRTY: u8 = 1; // marked: to compute (or to unmark if no input changed)
const FRONTIER: u8 = 2; // its dependents are not marked yet (an input: its change is not given yet)
const CHANGED: u8 = 4; // an input, the base or the edges changed since it was computed
const FULL: u8 = 8; // recompute from all inputs (not from the accumulated delta)
const DEAD: u8 = 16; // a free id

/// Delta updates of a sum between two full recomputes
pub const DELTA_LIMIT: u8 = 64;

/// A func node's formula: `f(g, node)`, reading the inputs with [`Graph::in_value`]
pub type Func = Arc<dyn Fn(&Graph, NodeId) -> f64 + Send + Sync>;

/// What a call refused (the Lua's `error`s)
#[derive(Clone, Debug, PartialEq)]
pub enum GraphError {
    /// `what: no node n`
    NoNode(&'static str, NodeId),
    /// link into an input node
    IsInput(NodeId),
    /// the link would close a cycle
    Cycle(NodeId, NodeId),
    /// set_coef of an edge that is not there
    NoEdge(NodeId, NodeId),
    /// set of a node that is not an input
    NotInput(NodeId),
}

impl fmt::Display for GraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphError::NoNode(what, n) => write!(f, "stellar.graph: {}: no node {}", what, n),
            GraphError::IsInput(n) => write!(f, "stellar.graph: link: node {} is an input", n),
            GraphError::Cycle(u, v) => write!(f, "stellar.graph: link {} -> {} would make a cycle", u, v),
            GraphError::NoEdge(u, v) => write!(f, "stellar.graph: set_coef: no edge {} -> {}", u, v),
            GraphError::NotInput(n) => write!(f, "stellar.graph: set: node {} is not an input", n),
        }
    }
}

impl std::error::Error for GraphError {}

/// Options of a new graph
#[derive(Clone, Debug)]
pub struct Options {
    /// initial node capacity (at least 16)
    pub nodes: usize,
    /// initial edge capacity (at least 16)
    pub edges: usize,
    /// a change smaller than epsilon * (1 + |value|) is not propagated; 0 propagates any change
    pub epsilon: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options { nodes: 1024, edges: 4096, epsilon: 0.0 }
    }
}

/// The pending invalidations ([`Graph::pending`])
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// nodes in the frontier (not marked through yet)
    pub frontier: usize,
    /// dirty nodes, all classes
    pub total: i64,
    /// dirty nodes by need, `dirty[c - 1]` for class c
    pub dirty: [i64; NCLASS],
    pub lo: i32,
    pub hi: i32,
}

/// Counters ([`Graph::stats`])
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    pub nodes: u64,
    pub edges: u64,
    pub capacity: u64,
    pub edge_capacity: u64,
    pub computes: u64,
    pub cutoffs: u64,
    pub deltas: u64,
    pub fulls: u64,
    pub changes: u64,
    pub sets: u64,
    pub marked: u64,
    pub pulls: u64,
    pub frontier: u64,
    pub levels: i64,
    pub bytes: u64,
}

/// The graph
pub struct Graph {
    eps: f64,

    // nodes: ids 1..nn, arrays sized ncap + 1
    ncap: usize,
    nn: u32,
    alive: u64,
    free_ids: Vec<u32>,

    op: Vec<u8>,
    flags: Vec<u8>,
    class: Vec<u8>,
    need: Vec<u8>,
    ndelta: Vec<u8>,
    level: Vec<i32>,
    visit: Vec<u32>,
    value: Vec<f64>,
    base: Vec<f64>,
    acc: Vec<f64>,     // sum and clamp: the unclamped sum
    pending: Vec<f64>, // sum and clamp: deltas not applied yet
    lo_v: Vec<f64>,    // clamp bounds
    hi_v: Vec<f64>,
    in_off: Vec<u32>,
    in_cnt: Vec<u32>,
    in_cap: Vec<u32>,
    out_off: Vec<u32>,
    out_cnt: Vec<u32>,
    out_cap: Vec<u32>,
    funcs: Vec<Option<Func>>,

    // edges: an input slot (source, coefficient, index of its slot in the source's dependents)
    // and a dependent slot (node, index of its slot in the node's inputs)
    icap: usize,
    ocap: usize,
    itop: usize,
    otop: usize,
    in_src: Vec<u32>,
    in_coef: Vec<f64>,
    in_back: Vec<u32>,
    out_dst: Vec<u32>,
    out_back: Vec<u32>,
    in_free: Vec<Vec<u32>>, // [log2 block size] = offsets
    out_free: Vec<Vec<u32>>,
    nedges: u64,

    frontier: Vec<u32>,
    bk: [Vec<Vec<u32>>; NCLASS], // bk[class - 1][level] = node ids (stale entries are skipped)
    lvl_n: Vec<i64>,             // [level] = bucket entries at that level, all classes
    lo: i32,
    hi: i32,
    ndirty: [i64; NCLASS + 1],
    epoch: u32,

    n_computes: u64,
    n_cutoffs: u64,
    n_deltas: u64,
    n_fulls: u64,
    n_changes: u64,
    n_sets: u64,
    n_marked: u64,
    n_pulls: u64,

    pull_stack: Vec<u32>,
    pull_list: Vec<u32>,
    pull_out: Vec<u32>,
    pull_count: Vec<u32>,
    need_stack: Vec<u32>,
    refresh_stack: Vec<u32>,
    level_stack: Vec<u32>,

    hook: Option<YieldHook>,
}

impl Default for Graph {
    fn default() -> Self {
        Graph::new()
    }
}

fn release(free: &mut Vec<Vec<u32>>, off: u32, size: u32) {
    let k = size.trailing_zeros() as usize;
    if free.len() <= k {
        free.resize_with(k + 1, Vec::new);
    }
    free[k].push(off);
}

fn take(free: &mut [Vec<u32>], size: u32) -> Option<u32> {
    free.get_mut(size.trailing_zeros() as usize).and_then(|fl| fl.pop())
}

impl Graph {
    pub fn new() -> Graph {
        Graph::with_options(Options::default())
    }

    pub fn with_options(o: Options) -> Graph {
        let ncap = o.nodes.max(16);
        let icap = o.edges.max(16);
        let n = ncap + 1;
        Graph {
            eps: o.epsilon,
            ncap,
            nn: 0,
            alive: 0,
            free_ids: Vec::new(),
            op: buffer::new(n),
            flags: buffer::new(n),
            class: buffer::new(n),
            need: buffer::new(n),
            ndelta: buffer::new(n),
            level: buffer::new(n),
            visit: buffer::new(n),
            value: buffer::new(n),
            base: buffer::new(n),
            acc: buffer::new(n),
            pending: buffer::new(n),
            lo_v: buffer::new(n),
            hi_v: buffer::new(n),
            in_off: buffer::new(n),
            in_cnt: buffer::new(n),
            in_cap: buffer::new(n),
            out_off: buffer::new(n),
            out_cnt: buffer::new(n),
            out_cap: buffer::new(n),
            funcs: vec![None; n],
            icap,
            ocap: icap,
            itop: 0,
            otop: 0,
            in_src: buffer::new(icap),
            in_coef: buffer::new(icap),
            in_back: buffer::new(icap),
            out_dst: buffer::new(icap),
            out_back: buffer::new(icap),
            in_free: Vec::new(),
            out_free: Vec::new(),
            nedges: 0,
            frontier: Vec::new(),
            bk: Default::default(),
            lvl_n: Vec::new(),
            lo: 1,
            hi: 0,
            ndirty: [0; NCLASS + 1],
            epoch: 0,
            n_computes: 0,
            n_cutoffs: 0,
            n_deltas: 0,
            n_fulls: 0,
            n_changes: 0,
            n_sets: 0,
            n_marked: 0,
            n_pulls: 0,
            pull_stack: Vec::new(),
            pull_list: Vec::new(),
            pull_out: Vec::new(),
            pull_count: Vec::new(),
            need_stack: Vec::new(),
            refresh_stack: Vec::new(),
            level_stack: Vec::new(),
            hook: None,
        }
    }

    /// Installs the yield hook ([`crate::slice`]), or removes it with `None`
    pub fn set_yield(&mut self, hook: Option<YieldHook>) {
        self.hook = hook;
    }

    /// Calls the yield hook (for the layers above: a modifier node made on demand)
    #[inline]
    pub fn tick(&mut self, what: &'static str) {
        slice::tick(&mut self.hook, what);
    }

    // storage --------------------------------------------------------------------------------

    fn grow_nodes(&mut self, want: usize) {
        let mut new = self.ncap;
        while new < want {
            new *= 2;
        }
        let b = new + 1;
        let h = &mut self.hook;
        buffer::grow(&mut self.op, b, h);
        buffer::grow(&mut self.flags, b, h);
        buffer::grow(&mut self.class, b, h);
        buffer::grow(&mut self.need, b, h);
        buffer::grow(&mut self.ndelta, b, h);
        buffer::grow(&mut self.level, b, h);
        buffer::grow(&mut self.visit, b, h);
        buffer::grow(&mut self.value, b, h);
        buffer::grow(&mut self.base, b, h);
        buffer::grow(&mut self.acc, b, h);
        buffer::grow(&mut self.pending, b, h);
        buffer::grow(&mut self.lo_v, b, h);
        buffer::grow(&mut self.hi_v, b, h);
        buffer::grow(&mut self.in_off, b, h);
        buffer::grow(&mut self.in_cnt, b, h);
        buffer::grow(&mut self.in_cap, b, h);
        buffer::grow(&mut self.out_off, b, h);
        buffer::grow(&mut self.out_cnt, b, h);
        buffer::grow(&mut self.out_cap, b, h);
        self.funcs.resize(b, None);
        self.ncap = new;
    }

    fn in_alloc(&mut self, size: u32) -> u32 {
        if let Some(off) = take(&mut self.in_free, size) {
            return off;
        }
        let size = size as usize;
        if self.itop + size > self.icap {
            let mut new = self.icap;
            while new < self.itop + size {
                new *= 2;
            }
            let h = &mut self.hook;
            buffer::grow(&mut self.in_src, new, h);
            buffer::grow(&mut self.in_coef, new, h);
            buffer::grow(&mut self.in_back, new, h);
            self.icap = new;
        }
        let off = self.itop;
        self.itop += size;
        off as u32
    }

    fn out_alloc(&mut self, size: u32) -> u32 {
        if let Some(off) = take(&mut self.out_free, size) {
            return off;
        }
        let size = size as usize;
        if self.otop + size > self.ocap {
            let mut new = self.ocap;
            while new < self.otop + size {
                new *= 2;
            }
            let h = &mut self.hook;
            buffer::grow(&mut self.out_dst, new, h);
            buffer::grow(&mut self.out_back, new, h);
            self.ocap = new;
        }
        let off = self.otop;
        self.otop += size;
        off as u32
    }

    // room for one more input of v / dependent of u
    fn in_reserve(&mut self, v: usize) {
        let (cnt, cap) = (self.in_cnt[v], self.in_cap[v]);
        if cnt < cap {
            return;
        }
        let size = if cap == 0 { 1 } else { cap * 2 };
        let off2 = self.in_alloc(size) as usize;
        let off = self.in_off[v] as usize;
        for k in 0..cnt as usize {
            self.in_src[off2 + k] = self.in_src[off + k];
            self.in_coef[off2 + k] = self.in_coef[off + k];
            self.in_back[off2 + k] = self.in_back[off + k];
        }
        if cap > 0 {
            release(&mut self.in_free, off as u32, cap);
        }
        self.in_off[v] = off2 as u32;
        self.in_cap[v] = size;
    }

    fn out_reserve(&mut self, u: usize) {
        let (cnt, cap) = (self.out_cnt[u], self.out_cap[u]);
        if cnt < cap {
            return;
        }
        let size = if cap == 0 { 1 } else { cap * 2 };
        let off2 = self.out_alloc(size) as usize;
        let off = self.out_off[u] as usize;
        for j in 0..cnt as usize {
            self.out_dst[off2 + j] = self.out_dst[off + j];
            self.out_back[off2 + j] = self.out_back[off + j];
        }
        if cap > 0 {
            release(&mut self.out_free, off as u32, cap);
        }
        self.out_off[u] = off2 as u32;
        self.out_cap[u] = size;
    }

    // dirty marking -------------------------------------------------------------------------

    #[inline]
    fn enqueue(&mut self, n: usize) {
        let l = self.level[n];
        let lu = l as usize;
        let b = &mut self.bk[self.need[n] as usize - 1];
        if b.len() <= lu {
            b.resize_with(lu + 1, Vec::new);
        }
        b[lu].push(n as u32);
        if self.lvl_n.len() <= lu {
            self.lvl_n.resize(lu + 1, 0);
        }
        self.lvl_n[lu] += 1;
        if l < self.lo {
            self.lo = l;
        }
        if l > self.hi {
            self.hi = l;
        }
    }

    // mark n dirty (with its dependents later, through the frontier)
    #[inline]
    fn touch(&mut self, n: usize) {
        let f = self.flags[n];
        if f & DIRTY == 0 {
            if f & FRONTIER == 0 {
                self.frontier.push(n as u32);
            }
            self.flags[n] = f | DIRTY | FRONTIER;
            let c = self.need[n] as usize;
            self.ndirty[c] += 1;
            self.enqueue(n);
            self.n_marked += 1;
        }
    }

    // an input, the base or an edge of v changed: d is the change of its sum (sum and clamp)
    fn changed_input(&mut self, v: usize, d: f64) {
        let o = self.op[v];
        if (o == SUM || o == CLAMP) && d - d == 0.0 {
            self.pending[v] += d;
            self.flags[v] |= CHANGED;
        } else {
            self.flags[v] |= CHANGED | FULL;
        }
        self.touch(v);
    }

    // n's value changed by d: give it to the dependents
    #[inline]
    fn push(&mut self, n: usize, d: f64) {
        let finite = d - d == 0.0;
        let off = self.out_off[n] as usize;
        let end = off + self.out_cnt[n] as usize;
        for j in off..end {
            let v = self.out_dst[j] as usize;
            let o = self.op[v];
            let mut f = self.flags[v];
            if (o == SUM || o == CLAMP) && finite {
                let k = self.in_off[v] as usize + self.out_back[j] as usize;
                self.pending[v] += self.in_coef[k] * d;
                f |= CHANGED;
            } else {
                f |= CHANGED | FULL;
            }
            self.flags[v] = f;
            if f & DIRTY == 0 {
                self.touch(v);
            }
        }
    }

    // process the frontier: at most `budget` work units (a node and its dependents)
    fn mark_inner(&mut self, budget: u64) -> u64 {
        let mut work: u64 = 0;
        while work < budget {
            let Some(u) = self.frontier.pop() else { break };
            slice::tick(&mut self.hook, "graph mark");
            let u = u as usize;
            let f = self.flags[u];
            if f & FRONTIER != 0 {
                self.flags[u] = f & !FRONTIER;
                if self.op[u] == INPUT {
                    let d = self.base[u] - self.value[u];
                    if d != 0.0 {
                        self.value[u] = self.base[u];
                        self.push(u, d);
                    }
                } else {
                    let off = self.out_off[u] as usize;
                    for j in off..off + self.out_cnt[u] as usize {
                        let v = self.out_dst[j] as usize;
                        self.touch(v);
                    }
                }
                work += 1 + self.out_cnt[u] as u64;
            }
        }
        work
    }

    // computing -----------------------------------------------------------------------------

    fn compute(&mut self, n: usize) {
        let f = self.flags[n];
        let c = self.need[n] as usize;
        self.ndirty[c] -= 1;
        if f & CHANGED == 0 {
            self.flags[n] = f & !(DIRTY | FULL);
            self.n_cutoffs += 1;
            return;
        }
        let o = self.op[n];
        let old = self.value[n];
        let new;
        if (o == SUM || o == CLAMP) && f & FULL == 0 && self.ndelta[n] < DELTA_LIMIT {
            let a = self.acc[n] + self.pending[n];
            self.acc[n] = a;
            self.pending[n] = 0.0;
            self.ndelta[n] += 1;
            new = if o == SUM { a } else { clamp(a, self.lo_v[n], self.hi_v[n]) };
            self.n_deltas += 1;
        } else {
            let off = self.in_off[n] as usize;
            let end = off + self.in_cnt[n] as usize;
            match o {
                SUM | CLAMP => {
                    let mut a = self.base[n];
                    for k in off..end {
                        a += self.in_coef[k] * self.value[self.in_src[k] as usize];
                    }
                    self.acc[n] = a;
                    self.pending[n] = 0.0;
                    self.ndelta[n] = 0;
                    new = if o == SUM { a } else { clamp(a, self.lo_v[n], self.hi_v[n]) };
                }
                PRODUCT => {
                    let mut p = self.base[n];
                    for k in off..end {
                        p *= self.in_coef[k] * self.value[self.in_src[k] as usize];
                    }
                    new = p;
                }
                MIN => {
                    let mut m = self.base[n];
                    for k in off..end {
                        let x = self.in_coef[k] * self.value[self.in_src[k] as usize];
                        if x < m {
                            m = x;
                        }
                    }
                    new = m;
                }
                MAX => {
                    let mut m = self.base[n];
                    for k in off..end {
                        let x = self.in_coef[k] * self.value[self.in_src[k] as usize];
                        if x > m {
                            m = x;
                        }
                    }
                    new = m;
                }
                FUNC => {
                    let func = self.funcs[n].clone().expect("func node without a function");
                    new = func(self, n as NodeId);
                }
                _ => new = self.base[n],
            }
            self.n_fulls += 1;
        }
        self.flags[n] = f & !(DIRTY | CHANGED | FULL);
        self.n_computes += 1;
        #[allow(clippy::float_cmp)]
        if new != old {
            let d = new - old;
            if self.eps > 0.0 && d.abs() <= self.eps * (1.0 + old.abs()) {
                return;
            }
            self.value[n] = new;
            self.n_changes += 1;
            self.push(n, d);
        }
    }

    // compute the dirty inputs of n (all of them are dirty: marking is complete) and n, by level
    fn pull(&mut self, n: usize) {
        self.n_pulls += 1;
        self.epoch += 1;
        if self.epoch >= 0x7fff_ffff {
            for i in 0..=self.nn as usize {
                self.visit[i] = 0;
            }
            self.epoch = 1;
        }
        let epoch = self.epoch;
        let mut st = std::mem::take(&mut self.pull_stack);
        let mut list = std::mem::take(&mut self.pull_list);
        st.clear();
        list.clear();
        st.push(n as u32);
        self.visit[n] = epoch;
        while let Some(x) = st.pop() {
            slice::tick(&mut self.hook, "graph pull");
            list.push(x);
            let x = x as usize;
            let off = self.in_off[x] as usize;
            for k in off..off + self.in_cnt[x] as usize {
                let s = self.in_src[k] as usize;
                if self.flags[s] & DIRTY != 0 && self.visit[s] != epoch {
                    self.visit[s] = epoch;
                    st.push(s as u32);
                }
            }
        }
        let nl = list.len();
        if nl > 64 {
            // a long list by level in buckets (a loop that can stop at a tick; the nodes of one
            // level do not read each other, so their order among themselves changes no value)
            let (mut lo_l, mut hi_l) = (i32::MAX, i32::MIN);
            for &x in &list {
                let l = self.level[x as usize];
                lo_l = lo_l.min(l);
                hi_l = hi_l.max(l);
            }
            let span = (hi_l - lo_l) as usize + 1;
            let mut pos = std::mem::take(&mut self.pull_count);
            pos.clear();
            pos.resize(span, 0);
            for &x in &list {
                pos[(self.level[x as usize] - lo_l) as usize] += 1;
            }
            let mut acc = 0;
            for p in pos.iter_mut() {
                let c = *p;
                *p = acc;
                acc += c;
            }
            let mut out = std::mem::take(&mut self.pull_out);
            out.clear();
            out.resize(nl, 0);
            for &x in &list {
                slice::tick(&mut self.hook, "graph pull");
                let l = (self.level[x as usize] - lo_l) as usize;
                out[pos[l] as usize] = x;
                pos[l] += 1;
            }
            std::mem::swap(&mut list, &mut out);
            self.pull_out = out;
            self.pull_count = pos;
        } else if nl > 1 {
            let level = &self.level;
            luasort::sort_by(&mut list, |a, b| level[*a as usize] < level[*b as usize])
                .expect("invalid order function for sorting");
        }
        for i in 0..nl {
            slice::tick(&mut self.hook, "graph pull");
            let x = list[i] as usize;
            if self.flags[x] & DIRTY != 0 {
                self.compute(x);
            }
        }
        self.pull_stack = st;
        self.pull_list = list;
    }

    // compute up to `budget` dirty nodes whose need is `c` or more urgent, lowest level first
    fn run_inner(&mut self, c: Class, budget: u64) -> u64 {
        if !self.frontier.is_empty() {
            self.mark_inner(u64::MAX);
        }
        let mut work: u64 = 0;
        let mut l = self.lo;
        while l <= self.hi && work < budget {
            let lu = l as usize;
            for k in 1..=c as usize {
                while work < budget {
                    let Some(x) = self.bk[k - 1].get_mut(lu).and_then(|b| b.pop()) else { break };
                    self.lvl_n[lu] -= 1;
                    work += 1;
                    let x = x as usize;
                    if self.flags[x] & DIRTY != 0 && self.level[x] == l && self.need[x] as usize == k {
                        self.compute(x);
                    }
                }
            }
            if work >= budget {
                break;
            }
            if l == self.lo && self.lvl_n.get(lu).copied().unwrap_or(0) == 0 {
                self.lo = l + 1;
            }
            l += 1;
        }
        work
    }

    // deadline classes ----------------------------------------------------------------------

    fn set_need(&mut self, x: usize, c: u8) {
        let old = self.need[x];
        if old != c {
            self.need[x] = c;
            if self.flags[x] & DIRTY != 0 {
                self.ndirty[old as usize] -= 1;
                self.ndirty[c as usize] += 1;
                self.enqueue(x);
            }
        }
    }

    // u's need becomes c or more urgent, and so do its inputs'
    fn lower_need(&mut self, u: usize, c: u8) {
        if self.need[u] <= c {
            return;
        }
        self.set_need(u, c);
        let mut st = std::mem::take(&mut self.need_stack);
        st.clear();
        st.push(u as u32);
        while let Some(x) = st.pop() {
            slice::tick(&mut self.hook, "graph needs");
            let x = x as usize;
            let off = self.in_off[x] as usize;
            for k in off..off + self.in_cnt[x] as usize {
                let s = self.in_src[k] as usize;
                if self.need[s] > c {
                    self.set_need(s, c);
                    st.push(s as u32);
                }
            }
        }
        self.need_stack = st;
    }

    // recompute u's need from its class and its dependents; when it becomes less urgent, its
    // inputs' may too
    fn refresh_need(&mut self, u: usize) {
        let mut st = std::mem::take(&mut self.refresh_stack);
        st.clear();
        st.push(u as u32);
        while let Some(x) = st.pop() {
            let x = x as usize;
            if self.flags[x] & DEAD == 0 {
                let mut c = self.class[x];
                let off = self.out_off[x] as usize;
                for j in off..off + self.out_cnt[x] as usize {
                    let d = self.need[self.out_dst[j] as usize];
                    if d < c {
                        c = d;
                    }
                }
                let old = self.need[x];
                if c > old {
                    self.set_need(x, c);
                    let io = self.in_off[x] as usize;
                    for k in io..io + self.in_cnt[x] as usize {
                        st.push(self.in_src[k]);
                    }
                } else if c < old {
                    // (lower_need uses its own stack)
                    self.lower_need(x, c);
                }
            }
        }
        self.refresh_stack = st;
    }

    // levels --------------------------------------------------------------------------------

    fn set_level(&mut self, x: usize, l: i32) {
        self.level[x] = l;
        if self.flags[x] & DIRTY != 0 {
            self.enqueue(x);
        }
    }

    // v's level becomes l and its dependents' rise as needed; true if u was reached (u -> v
    // would close a cycle). Levels stay a valid order either way.
    fn raise(&mut self, v: usize, l: i32, u: usize) -> bool {
        let mut cycle = false;
        self.set_level(v, l);
        let mut st = std::mem::take(&mut self.level_stack);
        st.clear();
        st.push(v as u32);
        while let Some(x) = st.pop() {
            slice::tick(&mut self.hook, "graph levels");
            let x = x as usize;
            if x == u {
                cycle = true;
            }
            let lx = self.level[x];
            let off = self.out_off[x] as usize;
            for j in off..off + self.out_cnt[x] as usize {
                let w = self.out_dst[j] as usize;
                if self.level[w] <= lx {
                    self.set_level(w, lx + 1);
                    st.push(w as u32);
                }
            }
        }
        self.level_stack = st;
        cycle
    }

    // edges ---------------------------------------------------------------------------------

    // remove the k-th input of v (and the matching dependent slot of its source)
    fn remove_edge(&mut self, v: usize, k: usize) -> usize {
        let io = self.in_off[v] as usize;
        let u = self.in_src[io + k] as usize;
        let j = self.in_back[io + k] as usize;
        let last = self.in_cnt[v] as usize - 1;
        if k != last {
            let (s, b) = (self.in_src[io + last], self.in_back[io + last]);
            self.in_src[io + k] = s;
            self.in_coef[io + k] = self.in_coef[io + last];
            self.in_back[io + k] = b;
            self.out_back[self.out_off[s as usize] as usize + b as usize] = k as u32;
        }
        self.in_cnt[v] = last as u32;
        let oo = self.out_off[u] as usize;
        let olast = self.out_cnt[u] as usize - 1;
        if j != olast {
            let (w, b) = (self.out_dst[oo + olast], self.out_back[oo + olast]);
            self.out_dst[oo + j] = w;
            self.out_back[oo + j] = b;
            self.in_back[self.in_off[w as usize] as usize + b as usize] = j as u32;
        }
        self.out_cnt[u] = olast as u32;
        self.nedges -= 1;
        u
    }

    // the index of the input slot of the edge u -> v, or None
    fn find_edge(&self, u: usize, v: usize) -> Option<usize> {
        if self.in_cnt[v] <= self.out_cnt[u] {
            let off = self.in_off[v] as usize;
            (0..self.in_cnt[v] as usize).rev().find(|&i| self.in_src[off + i] as usize == u)
        } else {
            let off = self.out_off[u] as usize;
            (0..self.out_cnt[u] as usize)
                .rev()
                .find(|&i| self.out_dst[off + i] as usize == v)
                .map(|i| self.out_back[off + i] as usize)
        }
    }

    fn check_node(&self, n: NodeId, what: &'static str) -> Result<usize, GraphError> {
        if n < 1 || n > self.nn || self.flags[n as usize] & DEAD != 0 {
            return Err(GraphError::NoNode(what, n));
        }
        Ok(n as usize)
    }

    // public ---------------------------------------------------------------------------------

    /// A new node: `op` with `base` (None: the op's default) in class `c`
    pub fn add(&mut self, o: Op, b: Option<f64>, c: Class) -> NodeId {
        assert!((FRAME..=READ).contains(&c), "stellar.graph: unknown class {}", c);
        let n = if let Some(n) = self.free_ids.pop() {
            n as usize
        } else {
            if self.nn as usize + 1 > self.ncap {
                self.grow_nodes(self.nn as usize + 1);
            }
            self.nn += 1;
            self.nn as usize
        };
        let b = b.unwrap_or(o.default_base());
        self.op[n] = o as u8;
        self.flags[n] = 0;
        self.class[n] = c;
        self.need[n] = c;
        self.ndelta[n] = 0;
        self.level[n] = 1;
        self.visit[n] = 0;
        self.base[n] = b;
        self.acc[n] = 0.0;
        self.pending[n] = 0.0;
        self.lo_v[n] = f64::NEG_INFINITY;
        self.hi_v[n] = f64::INFINITY;
        self.in_off[n] = 0;
        self.in_cnt[n] = 0;
        self.in_cap[n] = 0;
        self.out_off[n] = 0;
        self.out_cnt[n] = 0;
        self.out_cap[n] = 0;
        self.alive += 1;
        if o == Op::Input {
            self.value[n] = b;
        } else {
            self.value[n] = 0.0;
            self.changed_input(n, b); // computed when first needed
        }
        n as NodeId
    }

    pub fn input(&mut self, x: f64) -> NodeId {
        self.add(Op::Input, Some(x), READ)
    }
    pub fn sum(&mut self, b: f64) -> NodeId {
        self.add(Op::Sum, Some(b), READ)
    }
    pub fn product(&mut self, b: f64) -> NodeId {
        self.add(Op::Product, Some(b), READ)
    }
    pub fn min(&mut self, b: f64) -> NodeId {
        self.add(Op::Min, Some(b), READ)
    }
    pub fn max(&mut self, b: f64) -> NodeId {
        self.add(Op::Max, Some(b), READ)
    }

    /// A clamp node: min(max(base + sum, lo), hi)
    pub fn clamp(&mut self, lo: f64, hi: f64, b: f64, c: Class) -> NodeId {
        let n = self.add(Op::Clamp, Some(b), c);
        self.lo_v[n as usize] = lo;
        self.hi_v[n as usize] = hi;
        n
    }

    /// A func node: `f(g, node)`, reading the inputs with [`Graph::in_value`]
    pub fn func(&mut self, f: impl Fn(&Graph, NodeId) -> f64 + Send + Sync + 'static, c: Class) -> NodeId {
        self.func_arc(Arc::new(f), c)
    }

    pub fn func_arc(&mut self, f: Func, c: Class) -> NodeId {
        let n = self.add(Op::Func, Some(0.0), c);
        self.funcs[n as usize] = Some(f);
        n
    }

    /// v reads u, times coef
    pub fn link(&mut self, u: NodeId, v: NodeId, coef: f64) -> Result<(), GraphError> {
        let u = self.check_node(u, "link")?;
        let v = self.check_node(v, "link")?;
        if self.op[v] == INPUT {
            return Err(GraphError::IsInput(v as NodeId));
        }
        if u == v || (self.level[u] >= self.level[v] && self.raise(v, self.level[u] + 1, u)) {
            return Err(GraphError::Cycle(u as NodeId, v as NodeId));
        }
        self.in_reserve(v);
        self.out_reserve(u);
        let (k, j) = (self.in_cnt[v], self.out_cnt[u]);
        let io = (self.in_off[v] + k) as usize;
        let oo = (self.out_off[u] + j) as usize;
        self.in_src[io] = u as u32;
        self.in_coef[io] = coef;
        self.in_back[io] = j;
        self.out_dst[oo] = v as u32;
        self.out_back[oo] = k;
        self.in_cnt[v] = k + 1;
        self.out_cnt[u] = j + 1;
        self.nedges += 1;
        if self.need[v] < self.need[u] {
            self.lower_need(u, self.need[v]);
        }
        let d = coef * self.value[u];
        self.changed_input(v, d);
        Ok(())
    }

    /// Removes an edge u -> v (one of them, if several); false if there was none
    pub fn unlink(&mut self, u: NodeId, v: NodeId) -> Result<bool, GraphError> {
        let u = self.check_node(u, "unlink")?;
        let v = self.check_node(v, "unlink")?;
        let Some(k) = self.find_edge(u, v) else { return Ok(false) };
        let coef = self.in_coef[self.in_off[v] as usize + k];
        self.remove_edge(v, k);
        let d = -coef * self.value[u];
        self.changed_input(v, d);
        self.refresh_need(u);
        Ok(true)
    }

    pub fn set_coef(&mut self, u: NodeId, v: NodeId, coef: f64) -> Result<(), GraphError> {
        let u = self.check_node(u, "set_coef")?;
        let v = self.check_node(v, "set_coef")?;
        let Some(k) = self.find_edge(u, v) else { return Err(GraphError::NoEdge(u as NodeId, v as NodeId)) };
        let i = self.in_off[v] as usize + k;
        let d = (coef - self.in_coef[i]) * self.value[u];
        self.in_coef[i] = coef;
        self.changed_input(v, d);
        Ok(())
    }

    /// Sets an input: O(1), the change reaches the graph when the frontier is marked
    pub fn set(&mut self, u: NodeId, x: f64) -> Result<(), GraphError> {
        let i = u as usize;
        if u < 1 || u > self.nn || self.op[i] != INPUT || self.flags[i] & DEAD != 0 {
            return Err(GraphError::NotInput(u));
        }
        self.base[i] = x;
        self.n_sets += 1;
        let f = self.flags[i];
        #[allow(clippy::float_cmp)]
        if f & FRONTIER == 0 && x != self.value[i] {
            self.flags[i] = f | FRONTIER;
            self.frontier.push(u);
        }
        Ok(())
    }

    /// The base of a formula (the constant of a sum, the factor of a product, ...)
    pub fn set_base(&mut self, n: NodeId, b: f64) -> Result<(), GraphError> {
        let i = self.check_node(n, "set_base")?;
        if self.op[i] == INPUT {
            return self.set(n, b);
        }
        let d = b - self.base[i];
        self.base[i] = b;
        if d != 0.0 || self.op[i] != SUM {
            self.changed_input(i, d);
        }
        Ok(())
    }

    pub fn set_clamp(&mut self, n: NodeId, lo: f64, hi: f64) -> Result<(), GraphError> {
        let i = self.check_node(n, "set_clamp")?;
        self.lo_v[i] = lo;
        self.hi_v[i] = hi;
        self.flags[i] |= CHANGED | FULL;
        self.touch(i);
        Ok(())
    }

    pub fn set_class(&mut self, n: NodeId, c: Class) -> Result<(), GraphError> {
        let i = self.check_node(n, "set_class")?;
        assert!((FRAME..=READ).contains(&c), "stellar.graph: unknown class {}", c);
        self.class[i] = c;
        if c < self.need[i] {
            self.lower_need(i, c);
        } else {
            self.refresh_need(i);
        }
        Ok(())
    }

    /// Removes a node and its edges (its dependents lose its contribution)
    pub fn remove(&mut self, n: NodeId) -> Result<(), GraphError> {
        let n = self.check_node(n, "remove")?;
        while self.out_cnt[n] > 0 {
            let oo = (self.out_off[n] + self.out_cnt[n] - 1) as usize;
            let (v, k) = (self.out_dst[oo] as usize, self.out_back[oo] as usize);
            let coef = self.in_coef[self.in_off[v] as usize + k];
            self.remove_edge(v, k);
            let d = -coef * self.value[n];
            self.changed_input(v, d);
        }
        while self.in_cnt[n] > 0 {
            let u = self.remove_edge(n, self.in_cnt[n] as usize - 1);
            self.refresh_need(u);
        }
        if self.in_cap[n] > 0 {
            release(&mut self.in_free, self.in_off[n], self.in_cap[n]);
        }
        if self.out_cap[n] > 0 {
            release(&mut self.out_free, self.out_off[n], self.out_cap[n]);
        }
        self.in_cap[n] = 0;
        self.out_cap[n] = 0;
        if self.flags[n] & DIRTY != 0 {
            self.ndirty[self.need[n] as usize] -= 1;
        }
        self.flags[n] = DEAD;
        self.funcs[n] = None;
        self.free_ids.push(n as u32);
        self.alive -= 1;
        Ok(())
    }

    /// The exact value of a node (an input: the last value set)
    #[inline]
    pub fn get(&mut self, n: NodeId) -> f64 {
        let i = n as usize;
        if self.op[i] == INPUT {
            return self.base[i];
        }
        if !self.frontier.is_empty() {
            self.mark_inner(u64::MAX);
        }
        if self.flags[i] & DIRTY != 0 {
            self.pull(i);
        }
        self.value[i]
    }

    /// The cached value, possibly stale
    #[inline]
    pub fn peek(&self, n: NodeId) -> f64 {
        self.value[n as usize]
    }
    /// The value if it is known exact without computing: an input's, or a clean node's when
    /// marking is complete (what a reader on another thread may take)
    pub fn value_if_clean(&self, n: NodeId) -> Option<f64> {
        let i = n as usize;
        if self.op[i] == INPUT {
            Some(self.base[i])
        } else if self.frontier.is_empty() && self.flags[i] & DIRTY == 0 {
            Some(self.value[i])
        } else {
            None
        }
    }
    pub fn is_dirty(&self, n: NodeId) -> bool {
        self.flags[n as usize] & DIRTY != 0
    }
    pub fn op(&self, n: NodeId) -> Op {
        Op::from_u8(self.op[n as usize])
    }
    pub fn base(&self, n: NodeId) -> f64 {
        self.base[n as usize]
    }
    pub fn level(&self, n: NodeId) -> i32 {
        self.level[n as usize]
    }
    pub fn class(&self, n: NodeId) -> Class {
        self.class[n as usize]
    }
    pub fn need(&self, n: NodeId) -> Class {
        self.need[n as usize]
    }
    pub fn alive(&self, n: NodeId) -> bool {
        n >= 1 && n <= self.nn && self.flags[n as usize] & DEAD == 0
    }
    /// clamp bounds
    pub fn bounds(&self, n: NodeId) -> (f64, f64) {
        (self.lo_v[n as usize], self.hi_v[n as usize])
    }

    /// inputs of a node, k from 0 (for func nodes)
    #[inline]
    pub fn nin(&self, n: NodeId) -> usize {
        self.in_cnt[n as usize] as usize
    }
    #[inline]
    pub fn in_node(&self, n: NodeId, k: usize) -> NodeId {
        self.in_src[self.in_off[n as usize] as usize + k]
    }
    #[inline]
    pub fn in_coef(&self, n: NodeId, k: usize) -> f64 {
        self.in_coef[self.in_off[n as usize] as usize + k]
    }
    #[inline]
    pub fn in_value(&self, n: NodeId, k: usize) -> f64 {
        self.value[self.in_src[self.in_off[n as usize] as usize + k] as usize]
    }
    pub fn nout(&self, n: NodeId) -> usize {
        self.out_cnt[n as usize] as usize
    }
    pub fn out_node(&self, n: NodeId, j: usize) -> NodeId {
        self.out_dst[self.out_off[n as usize] as usize + j]
    }

    /// Marks up to `budget` work units of the frontier; -> work done
    pub fn mark(&mut self, budget: u64) -> u64 {
        self.mark_inner(budget)
    }

    /// Computes up to `budget` nodes needed by class c (or more urgent); -> work done
    pub fn run(&mut self, c: Class, budget: u64) -> u64 {
        self.run_inner(c, budget)
    }

    pub fn flush(&mut self, c: Class) -> u64 {
        self.run_inner(c, u64::MAX)
    }

    /// The pending invalidations
    pub fn pending(&self) -> Pending {
        let mut dirty = [0; NCLASS];
        dirty.copy_from_slice(&self.ndirty[1..]);
        Pending { frontier: self.frontier.len(), total: dirty.iter().sum(), dirty, lo: self.lo, hi: self.hi }
    }

    /// Dirty nodes needed by class c or more urgent (marking must be complete for an exact count)
    pub fn dirty_count(&self, c: Class) -> i64 {
        self.ndirty[1..=c as usize].iter().sum()
    }

    pub fn frontier_size(&self) -> usize {
        self.frontier.len()
    }

    /// f(node, class, level) for every pending dirty node needed by class c or more urgent, in the
    /// order run would compute them
    pub fn each_pending(&mut self, c: Class, mut f: impl FnMut(NodeId, Class, i32)) {
        if !self.frontier.is_empty() {
            self.mark_inner(u64::MAX);
        }
        for l in self.lo..=self.hi {
            for k in 1..=c as usize {
                if let Some(b) = self.bk[k - 1].get(l as usize) {
                    for &x in b.iter().rev() {
                        let xi = x as usize;
                        if self.flags[xi] & DIRTY != 0 && self.level[xi] == l && self.need[xi] as usize == k {
                            f(x, k as Class, l);
                        }
                    }
                }
            }
        }
    }

    /// (alive nodes, edges)
    pub fn count(&self) -> (u64, u64) {
        (self.alive, self.nedges)
    }

    pub fn stats(&self) -> Stats {
        Stats {
            nodes: self.alive,
            edges: self.nedges,
            capacity: self.ncap as u64,
            edge_capacity: self.icap as u64,
            computes: self.n_computes,
            cutoffs: self.n_cutoffs,
            deltas: self.n_deltas,
            fulls: self.n_fulls,
            changes: self.n_changes,
            sets: self.n_sets,
            marked: self.n_marked,
            pulls: self.n_pulls,
            frontier: self.frontier.len() as u64,
            levels: self.hi as i64,
            bytes: ((self.ncap + 1) * (5 + 4 + 4 + 6 * 8 + 6 * 4) + self.icap * 16 + self.ocap * 8) as u64,
        }
    }

    /// Checks every invariant (for tests): edges and back-pointers, levels, needs, marking, and the
    /// cached value of every clean node against its formula
    pub fn check(&self, tolerance: f64) -> Result<(), String> {
        let nfront = self.frontier.len();
        let mut nd = [0i64; NCLASS + 1];
        for n in 1..=self.nn as usize {
            if self.flags[n] & DEAD != 0 {
                continue;
            }
            let io = self.in_off[n] as usize;
            for k in 0..self.in_cnt[n] as usize {
                let (s, j) = (self.in_src[io + k] as usize, self.in_back[io + k] as usize);
                if self.flags[s] & DEAD != 0 {
                    return Err(format!("node {} reads dead node {}", n, s));
                }
                let so = self.out_off[s] as usize;
                if self.out_dst[so + j] as usize != n || self.out_back[so + j] as usize != k {
                    return Err(format!("edge {} -> {}: bad back-pointer", s, n));
                }
                if self.level[s] >= self.level[n] {
                    return Err(format!("edge {} -> {}: levels {} >= {}", s, n, self.level[s], self.level[n]));
                }
                if self.need[s] > self.need[n] {
                    return Err(format!("edge {} -> {}: need {} > {}", s, n, self.need[s], self.need[n]));
                }
            }
            let oo = self.out_off[n] as usize;
            for j in 0..self.out_cnt[n] as usize {
                let (v, k) = (self.out_dst[oo + j] as usize, self.out_back[oo + j] as usize);
                let vo = self.in_off[v] as usize;
                if self.in_src[vo + k] as usize != n || self.in_back[vo + k] as usize != j {
                    return Err(format!("edge {} -> {}: bad dependent slot", n, v));
                }
                if nfront == 0 && self.flags[n] & DIRTY != 0 && self.flags[v] & DIRTY == 0 {
                    return Err(format!("node {} is dirty, its dependent {} is not", n, v));
                }
            }
            if self.need[n] > self.class[n] {
                return Err(format!("node {}: need {} > class {}", n, self.need[n], self.class[n]));
            }
            let o = self.op[n];
            if self.flags[n] & DIRTY != 0 {
                nd[self.need[n] as usize] += 1;
            } else if o != INPUT && o != FUNC && nfront == 0 {
                let cnt = self.in_cnt[n] as usize;
                let term = |k: usize| self.in_coef[io + k] * self.value[self.in_src[io + k] as usize];
                let mut x = self.base[n];
                match o {
                    SUM | CLAMP => {
                        for k in 0..cnt {
                            x += term(k);
                        }
                        if o == CLAMP {
                            x = x.max(self.lo_v[n]).min(self.hi_v[n]);
                        }
                    }
                    PRODUCT => {
                        for k in 0..cnt {
                            x = x * self.in_coef[io + k] * self.value[self.in_src[io + k] as usize];
                        }
                    }
                    _ => {
                        for k in 0..cnt {
                            let y = term(k);
                            if (o == MIN && y < x) || (o == MAX && y > x) {
                                x = y;
                            }
                        }
                    }
                }
                let tol = (tolerance * (1.0 + x.abs())).max(self.eps * (1.0 + x.abs()) * 4.0);
                #[allow(clippy::float_cmp)]
                if x != self.value[n] && !((x - self.value[n]).abs() <= tol) {
                    return Err(format!(
                        "node {} ({}): cached {:e}, formula {:e}",
                        n,
                        Op::from_u8(o).name(),
                        self.value[n],
                        x
                    ));
                }
            }
        }
        for c in 1..=NCLASS {
            if nd[c] != self.ndirty[c] {
                return Err(format!("class {}: {} dirty nodes, counted {}", c, nd[c], self.ndirty[c]));
            }
        }
        Ok(())
    }
}

#[inline]
fn clamp(a: f64, lo: f64, hi: f64) -> f64 {
    // the Lua's `a < lo and lo or (a > hi and hi or a)` (NaN passes through)
    if a < lo {
        lo
    } else if a > hi {
        hi
    } else {
        a
    }
}

// a graph moves between threads and may be read from several (`&Graph`)
#[allow(dead_code)]
fn assert_send_sync() {
    fn is<T: Send + Sync>() {}
    is::<Graph>();
}

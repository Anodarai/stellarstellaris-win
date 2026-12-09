//! The oracle of the core graph: random operation sequences driven through the Lua graph
//! (`stellar.graph.core` in LuaJIT) and the Rust graph, every result compared bit for bit: node
//! ids, link results, every value read, and at checkpoints every node's cached value, dirty flag,
//! level and need, the pending counts and the counters (computes, deltas, fulls, cutoffs, ...).
//!
//!   ORACLE_SEED=1 ORACLE_ROUNDS=200 cargo test --release --test oracle_core

mod common;
mod oracle;

use common::Rng;
use mlua::{Function, Table};
use stellar_graph::core::{Graph, Op, Options, NCLASS};
use stellar_graph::NodeId;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

const HUGE: f64 = -1.0; // a budget of math.huge

const DRIVER: &str = r#"
local core = require("stellar.graph.core")
local huge = math.huge
local function f(gg, n)
    local t = 0
    for k = 0, gg:nin(n) - 1 do
        t = t + math.abs(gg:in_value(n, k))
    end
    return 0.5 * t + gg:nin(n)
end
local function budget(b) if b < 0 then return huge end return b end
return function(nodes, edges, eps, ops)
    local g = core.new({ nodes = nodes, edges = edges, epsilon = eps })
    local out, n = {}, 0
    local function put(x) n = n + 1; out[n] = x end
    local function try(ok) put(ok and 1 or -1) end
    for i = 1, #ops do
        local o = ops[i]
        local k = o[1]
        if k == 1 then
            local op, c = o[2], o[4]
            if op == core.FUNC then put(g:func(f, c)) else put(g:add(op, o[3], c)) end
        elseif k == 2 then try(pcall(g.link, g, o[2], o[3], o[4]))
        elseif k == 3 then
            local ok, r = pcall(g.unlink, g, o[2], o[3])
            put(ok and (r and 1 or 0) or -1)
        elseif k == 4 then try(pcall(g.set_coef, g, o[2], o[3], o[4]))
        elseif k == 5 then try(pcall(g.set, g, o[2], o[3]))
        elseif k == 6 then try(pcall(g.set_base, g, o[2], o[3]))
        elseif k == 7 then try(pcall(g.set_class, g, o[2], o[3]))
        elseif k == 8 then try(pcall(g.remove, g, o[2]))
        elseif k == 9 then put(g:mark(budget(o[2])))
        elseif k == 10 then put(g:run(o[2], budget(o[3])))
        elseif k == 11 then put(g:get(o[2]))
        elseif k == 12 then
            for x = 1, o[2] do
                if g:alive(x) then
                    put(x); put(g:peek(x)); put(g:is_dirty(x) and 1 or 0); put(g:level(x)); put(g:need(x)); put(g:class(x))
                end
            end
            local p = g:pending()
            put(p.frontier); put(p.total)
            for c = 1, 5 do put(p.dirty[c]) end
            put(p.lo); put(p.hi)
            local s = g:stats()
            put(s.computes); put(s.cutoffs); put(s.deltas); put(s.fulls); put(s.changes); put(s.sets)
            put(s.marked); put(s.pulls); put(s.nodes); put(s.edges)
        elseif k == 13 then try(pcall(g.set_clamp, g, o[2], o[3], o[4]))
        elseif k == 14 then put(g:flush(o[2]))
        elseif k == 15 then
            g:each_pending(o[2], function(x, c, l) put(x); put(c); put(l) end)
            put(-1)
        elseif k == 16 then put(g:clamp(o[2], o[3], o[4], o[5]))
        end
    end
    g:free()
    return out
end
"#;

fn test_func(g: &Graph, x: NodeId) -> f64 {
    let mut t = 0.0;
    for k in 0..g.nin(x) {
        t += g.in_value(x, k).abs();
    }
    0.5 * t + g.nin(x) as f64
}

fn budget(b: f64) -> u64 {
    if b < 0.0 {
        u64::MAX
    } else {
        b as u64
    }
}

/// one random round: the ops, run on the Rust graph as they are made; -> (ops, trace, labels)
fn round(rng: &mut Rng, nodes_cap: usize, edges_cap: usize, eps: f64) -> (Vec<[f64; 5]>, Vec<f64>, Vec<String>, Option<String>) {
    let mut g = Graph::with_options(Options { nodes: nodes_cap, edges: edges_cap, epsilon: eps });
    let mut ops: Vec<[f64; 5]> = Vec::new();
    let mut out: Vec<f64> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    let mut nodes: Vec<NodeId> = Vec::new();
    let mut inputs: Vec<NodeId> = Vec::new();
    let mut maxid: NodeId = 0;
    let size = rng.range(20, 260) as usize;
    let steps = rng.range(200, 700);
    let put = |out: &mut Vec<f64>, labels: &mut Vec<String>, x: f64, l: String| {
        out.push(x);
        labels.push(l);
    };
    let res = |r: bool| if r { 1.0 } else { -1.0 };
    let pick = |rng: &mut Rng, list: &Vec<NodeId>| list[rng.int(list.len() as i64) as usize - 1];
    let value = |rng: &mut Rng| -> f64 {
        match rng.int(4) {
            1 => rng.range(-5, 5) as f64,
            2 => rng.range(-10, 10) as f64 + rng.float(),
            3 => rng.float() * 1e6 - 5e5,
            _ => (rng.range(-1000, 1000) as f64) * 0.1,
        }
    };
    for step in 0..(size as i64 + steps) {
        let building = (step as usize) < size;
        let what = if building { if rng.int(3) == 1 { 2 } else { 1 } } else { rng.int(20) };
        let op: [f64; 5];
        match what {
            1 => {
                // a node
                let kind = rng.int(12);
                let c = if rng.int(4) == 1 { rng.range(1, 5) } else { 5 } as f64;
                if kind == 9 {
                    let lo = rng.range(-5, 0) as f64 + rng.float();
                    let hi = lo + rng.range(0, 10) as f64;
                    let b = value(rng);
                    op = [16.0, lo, hi, b, c];
                    let n = g.clamp(lo, hi, b, c as u8);
                    put(&mut out, &mut labels, n as f64, format!("clamp {}", n));
                    nodes.push(n);
                    maxid = maxid.max(n);
                } else {
                    let (o, b) = match kind {
                        1..=3 => (Op::Input, value(rng)),
                        4..=6 => (Op::Sum, value(rng)),
                        7 => (Op::Product, [1.0, 0.5, 2.0, -1.5][rng.int(4) as usize - 1]),
                        8 => (Op::Min, 100.0),
                        10 => (Op::Max, -100.0),
                        _ => (Op::Func, 0.0),
                    };
                    op = [1.0, o as u8 as f64, b, c, 0.0];
                    let n = if o == Op::Func { g.func(test_func, c as u8) } else { g.add(o, Some(b), c as u8) };
                    put(&mut out, &mut labels, n as f64, format!("add {} {}", o.name(), n));
                    if o == Op::Input {
                        inputs.push(n);
                    }
                    nodes.push(n);
                    maxid = maxid.max(n);
                }
            }
            2..=4 if !nodes.is_empty() => {
                let (u, v) = (pick(rng, &nodes), pick(rng, &nodes));
                if !(g.alive(u) && g.alive(v)) || (g.op(v) == Op::Product && g.nin(v) >= 3) {
                    continue;
                }
                let coef = [1.0, 1.0, 2.0, -1.0, 0.5, 1.3, 0.1][rng.int(7) as usize - 1];
                op = [2.0, u as f64, v as f64, coef, 0.0];
                let r = g.link(u, v, coef).is_ok();
                put(&mut out, &mut labels, res(r), format!("link {} -> {}", u, v));
            }
            5..=7 if !inputs.is_empty() => {
                let u = pick(rng, &inputs);
                if !g.alive(u) {
                    continue;
                }
                let x = value(rng);
                op = [5.0, u as f64, x, 0.0, 0.0];
                let r = g.set(u, x).is_ok();
                put(&mut out, &mut labels, res(r), format!("set {}", u));
            }
            8 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) || g.nin(v) == 0 {
                    continue;
                }
                let u = g.in_node(v, rng.range(0, g.nin(v) as i64 - 1) as usize);
                op = [3.0, u as f64, v as f64, 0.0, 0.0];
                let r = g.unlink(u, v).unwrap();
                put(&mut out, &mut labels, if r { 1.0 } else { 0.0 }, format!("unlink {} -> {}", u, v));
            }
            9 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) || g.nin(v) == 0 {
                    continue;
                }
                let u = g.in_node(v, rng.range(0, g.nin(v) as i64 - 1) as usize);
                let c = rng.range(-3, 3) as f64 * 0.7;
                op = [4.0, u as f64, v as f64, c, 0.0];
                let r = g.set_coef(u, v, c).is_ok();
                put(&mut out, &mut labels, res(r), format!("set_coef {} -> {}", u, v));
            }
            10 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) || g.op(v) == Op::Func {
                    continue;
                }
                let b = value(rng);
                op = [6.0, v as f64, b, 0.0, 0.0];
                let r = g.set_base(v, b).is_ok();
                put(&mut out, &mut labels, res(r), format!("set_base {}", v));
            }
            11 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) {
                    continue;
                }
                let c = rng.range(1, 5) as f64;
                op = [7.0, v as f64, c, 0.0, 0.0];
                let r = g.set_class(v, c as u8).is_ok();
                put(&mut out, &mut labels, res(r), format!("set_class {}", v));
            }
            12 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) || rng.int(3) != 1 {
                    continue;
                }
                op = [8.0, v as f64, 0.0, 0.0, 0.0];
                let r = g.remove(v).is_ok();
                put(&mut out, &mut labels, res(r), format!("remove {}", v));
            }
            13 => {
                let b = if rng.int(4) == 1 { HUGE } else { rng.range(0, 40) as f64 };
                op = [9.0, b, 0.0, 0.0, 0.0];
                let w = g.mark(budget(b));
                put(&mut out, &mut labels, w as f64, "mark".into());
            }
            14 => {
                let c = rng.range(1, 5) as f64;
                let b = if rng.int(4) == 1 { HUGE } else { rng.range(0, 60) as f64 };
                op = [10.0, c, b, 0.0, 0.0];
                let w = g.run(c as u8, budget(b));
                put(&mut out, &mut labels, w as f64, "run".into());
            }
            15..=17 => {
                // reads: one node, or a burst of input changes and a read
                if rng.int(3) == 1 && !inputs.is_empty() {
                    for _ in 0..rng.range(1, 20) {
                        let u = pick(rng, &inputs);
                        if g.alive(u) {
                            let x = value(rng);
                            ops.push([5.0, u as f64, x, 0.0, 0.0]);
                            let r = g.set(u, x).is_ok();
                            put(&mut out, &mut labels, res(r), format!("set {}", u));
                        }
                    }
                }
                let v = pick(rng, &nodes);
                if !g.alive(v) {
                    continue;
                }
                op = [11.0, v as f64, 0.0, 0.0, 0.0];
                let x = g.get(v);
                put(&mut out, &mut labels, x, format!("get {} ({})", v, g.op(v).name()));
            }
            18 => {
                let v = pick(rng, &nodes);
                if !g.alive(v) || g.op(v) != Op::Clamp {
                    continue;
                }
                let lo = rng.range(-5, 0) as f64;
                let hi = lo + rng.range(0, 10) as f64 + 0.25;
                op = [13.0, v as f64, lo, hi, 0.0];
                let r = g.set_clamp(v, lo, hi).is_ok();
                put(&mut out, &mut labels, res(r), format!("set_clamp {}", v));
            }
            19 => {
                let c = rng.range(1, 5) as f64;
                if rng.int(2) == 1 {
                    op = [14.0, c, 0.0, 0.0, 0.0];
                    let w = g.flush(c as u8);
                    put(&mut out, &mut labels, w as f64, "flush".into());
                } else {
                    op = [15.0, c, 0.0, 0.0, 0.0];
                    let mut list = Vec::new();
                    g.each_pending(c as u8, |x, c, l| list.extend([x as f64, c as f64, l as f64]));
                    for x in list {
                        put(&mut out, &mut labels, x, "each_pending".into());
                    }
                    put(&mut out, &mut labels, -1.0, "each_pending end".into());
                }
            }
            _ => {
                op = [12.0, maxid as f64, 0.0, 0.0, 0.0];
                snapshot(&g, maxid, &mut out, &mut labels);
            }
        }
        ops.push(op);
    }
    // the end: everything read, then a snapshot
    for &v in &nodes {
        if g.alive(v) {
            ops.push([11.0, v as f64, 0.0, 0.0, 0.0]);
            let x = g.get(v);
            put(&mut out, &mut labels, x, format!("final get {}", v));
        }
    }
    ops.push([12.0, maxid as f64, 0.0, 0.0, 0.0]);
    snapshot(&g, maxid, &mut out, &mut labels);
    // values may drift from their formula (products of large values feed delta-updated sums): the
    // same drift as the Lua's, which the comparison checks; the structure must hold
    let drift = match g.check(1e-6) {
        Err(m) if m.contains("cached") => Some(m),
        Err(m) => panic!("invariant: {}", m),
        Ok(()) => None,
    };
    (ops, out, labels, drift)
}

fn snapshot(g: &Graph, maxid: NodeId, out: &mut Vec<f64>, labels: &mut Vec<String>) {
    for x in 1..=maxid {
        if g.alive(x) {
            for (v, l) in [
                (x as f64, "id"),
                (g.peek(x), "peek"),
                (g.is_dirty(x) as u8 as f64, "dirty"),
                (g.level(x) as f64, "level"),
                (g.need(x) as f64, "need"),
                (g.class(x) as f64, "class"),
            ] {
                out.push(v);
                labels.push(format!("snapshot {} {}", x, l));
            }
        }
    }
    let p = g.pending();
    let mut tail = vec![(p.frontier as f64, "frontier"), (p.total as f64, "total")];
    for c in 0..NCLASS {
        tail.push((p.dirty[c] as f64, "dirty"));
    }
    tail.push((p.lo as f64, "lo"));
    tail.push((p.hi as f64, "hi"));
    let s = g.stats();
    for (v, l) in [
        (s.computes, "computes"),
        (s.cutoffs, "cutoffs"),
        (s.deltas, "deltas"),
        (s.fulls, "fulls"),
        (s.changes, "changes"),
        (s.sets, "sets"),
        (s.marked, "marked"),
        (s.pulls, "pulls"),
        (s.nodes, "nodes"),
        (s.edges, "edges"),
    ] {
        tail.push((v as f64, l));
    }
    for (v, l) in tail {
        out.push(v);
        labels.push(format!("snapshot {}", l));
    }
}

#[test]
fn random_sequences_against_the_lua_graph() {
    let lua = oracle::lua();
    let run: Function = lua.load(DRIVER).eval().unwrap();
    let seed = env("ORACLE_SEED", 1);
    let rounds = env("ORACLE_ROUNDS", 60);
    let mut rng = Rng::new(seed);
    let (mut nops, mut nvalues, mut ndrift) = (0usize, 0usize, 0usize);
    for r in 0..rounds {
        let small = rng.int(3) == 1;
        let (ncap, ecap) = if small { (16, 16) } else { (1024, 4096) };
        let eps = if rng.int(5) == 1 { 1e-9 } else { 0.0 };
        let (ops, trace, labels, drift) = round(&mut rng, ncap, ecap, eps);
        let t: Table = lua.create_table().unwrap();
        for (i, o) in ops.iter().enumerate() {
            t.raw_set(i + 1, lua.create_sequence_from(o.iter().copied()).unwrap()).unwrap();
        }
        let lt: Vec<f64> = run.call((ncap, ecap, eps, t)).unwrap();
        oracle::same(&format!("round {} (seed {})", r, seed), &trace, &lt, &labels);
        if drift.is_some() {
            ndrift += 1;
        }
        nops += ops.len();
        nvalues += trace.len();
    }
    println!(
        "oracle_core: {} rounds, {} operations, {} values compared bit for bit ({} rounds drifted from the formula, as the Lua did)",
        rounds, nops, nvalues, ndrift
    );
}

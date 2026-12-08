//! The unit tests of `tools/graph_test.lua`, ported: the graph, its scheduler and the modifier,
//! node and economy layers, offline. The random tests build graphs of a few dozen nodes, change them
//! at random (inputs, edges, coefficients, classes, removals) between partial runs, and compare
//! every value with a naive evaluation from scratch.
//!
//!   GRAPH_TEST_SEED=12345 GRAPH_TEST_ROUNDS=40 cargo test --test graph_test

mod common;

use std::collections::HashMap;

use common::{eq, minipdx, near, Rng};
use stellar_graph::core::{Graph, Op, Options, FRAME, MONTH, READ, TICK};
use stellar_graph::economy::{Block, Categories, Category, Economy, Triggered, UnitSpec};
use stellar_graph::modifier_types::{self, Definition, Folders};
use stellar_graph::modifiers::{Definitions, Tree};
use stellar_graph::nodes::{self, Mirror};
use stellar_graph::schedule::{Options as SOptions, Scheduler};
use stellar_graph::NodeId;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

#[track_caller]
fn ok_check(g: &Graph) {
    if let Err(m) = g.check(1e-9) {
        panic!("invariant: {}", m);
    }
}

fn opts(nodes: usize, edges: usize) -> Options {
    Options { nodes, edges, epsilon: 0.0 }
}

// the func of the random tests: 0.5 * sum |x| + #inputs
fn test_func(g: &Graph, x: NodeId) -> f64 {
    let mut t = 0.0;
    for k in 0..g.nin(x) {
        t += g.in_value(x, k).abs();
    }
    0.5 * t + g.nin(x) as f64
}

// naive evaluation of a node from scratch
fn naive(g: &Graph, n: NodeId, memo: &mut HashMap<NodeId, f64>, bounds: &HashMap<NodeId, (f64, f64)>) -> f64 {
    if let Some(&v) = memo.get(&n) {
        return v;
    }
    let o = g.op(n);
    let v = if o == Op::Input {
        g.base(n)
    } else {
        let raw: Vec<f64> = (0..g.nin(n)).map(|k| naive(g, g.in_node(n, k), memo, bounds)).collect();
        let xs: Vec<f64> = (0..g.nin(n)).map(|k| g.in_coef(n, k) * raw[k]).collect();
        match o {
            Op::Sum | Op::Clamp => {
                let mut v = g.base(n);
                for x in &xs {
                    v += x;
                }
                if o == Op::Clamp {
                    let b = bounds[&n];
                    v = v.max(b.0).min(b.1);
                }
                v
            }
            Op::Product => xs.iter().fold(g.base(n), |v, x| v * x),
            Op::Min => xs.iter().fold(g.base(n), |v, &x| v.min(x)),
            Op::Max => xs.iter().fold(g.base(n), |v, &x| v.max(x)),
            Op::Func => 0.5 * raw.iter().map(|v| v.abs()).sum::<f64>() + raw.len() as f64,
            Op::Input => unreachable!(),
        }
    };
    memo.insert(n, v);
    v
}

// core ---------------------------------------------------------------------------------------

#[test]
fn formulas() {
    let mut g = Graph::with_options(opts(16, 16));
    let (a, b, c) = (g.input(2.0), g.input(3.0), g.input(-4.0));
    let s = g.sum(1.0);
    g.link(a, s, 2.0).unwrap();
    g.link(b, s, 1.0).unwrap();
    eq(g.get(s), 8.0, "sum");
    let p = g.product(0.5);
    g.link(a, p, 1.0).unwrap();
    g.link(b, p, 2.0).unwrap();
    eq(g.get(p), 6.0, "product");
    let (mn, mx) = (g.add(Op::Min, None, READ), g.add(Op::Max, None, READ));
    for x in [a, b, c] {
        g.link(x, mn, 1.0).unwrap();
        g.link(x, mx, 1.0).unwrap();
    }
    eq(g.get(mn), -4.0, "min");
    eq(g.get(mx), 3.0, "max");
    let cl = g.clamp(0.0, 5.0, 0.0, READ);
    g.link(s, cl, 1.0).unwrap();
    eq(g.get(cl), 5.0, "clamp");
    let f = g.func(|gg: &Graph, n| gg.in_value(n, 0).powi(2) + gg.in_value(n, 1), READ);
    g.link(a, f, 1.0).unwrap();
    g.link(c, f, 1.0).unwrap();
    eq(g.get(f), 0.0, "func");
    g.set(a, 3.0).unwrap();
    eq(g.get(s), 10.0, "sum after set");
    eq(g.get(cl), 5.0, "clamp after set");
    eq(g.get(f), 5.0, "func after set");
    eq(g.get(p), 9.0, "product after set");
    ok_check(&g);
}

#[test]
fn lazy_nothing_computed_before_it_is_needed() {
    let mut g = Graph::new();
    let a = g.input(1.0);
    let s = g.sum(0.0);
    g.link(a, s, 1.0).unwrap();
    let t = g.sum(0.0);
    g.link(s, t, 10.0).unwrap();
    eq(g.get(t), 10.0, "t");
    let before = g.stats().computes;
    for i in 1..=100 {
        g.set(a, i as f64).unwrap();
    }
    assert_eq!(g.stats().computes, before, "computes after sets");
    assert_eq!(g.frontier_size(), 1, "one input in the frontier");
    g.mark(1_000_000_000);
    let p = g.pending();
    assert_eq!(p.frontier, 0, "frontier drained");
    assert_eq!(p.total, 2, "two dirty nodes");
    assert_eq!(g.stats().computes, before, "marking computes nothing");
    eq(g.get(t), 1000.0, "t");
    assert_eq!(g.stats().computes - before, 2, "two computes");
    eq(g.get(t), 1000.0, "cached");
    assert_eq!(g.stats().computes - before, 2, "no compute for a clean read");
    ok_check(&g);
}

#[test]
fn early_cutoff() {
    let mut g = Graph::new();
    let a = g.input(10.0);
    let cl = g.clamp(0.0, 5.0, 0.0, READ);
    g.link(a, cl, 1.0).unwrap();
    let t = g.sum(0.0);
    g.link(cl, t, 1.0).unwrap();
    let u = g.product(2.0);
    g.link(t, u, 1.0).unwrap();
    eq(g.get(u), 10.0, "u");
    g.set(a, 20.0).unwrap(); // the clamp absorbs it
    g.mark(1_000_000_000);
    assert_eq!(g.pending().total, 3, "three marked");
    let s0 = g.stats();
    g.flush(READ);
    let s1 = g.stats();
    assert_eq!(s1.computes - s0.computes, 1, "only the clamp is computed");
    assert_eq!(s1.cutoffs - s0.cutoffs, 2, "the others are unmarked");
    eq(g.get(u), 10.0, "u");
    ok_check(&g);
}

#[test]
fn delta_sums_no_drift() {
    let mut rng = Rng::new(env("GRAPH_TEST_SEED", 12345));
    let mut g = Graph::new();
    let s = g.sum(0.0);
    let mut ins = Vec::new();
    for i in 1..=1000 {
        let n = g.input(i as f64 * 0.1);
        g.link(n, s, (1 + i % 3) as f64).unwrap();
        ins.push(n);
    }
    let exact = |g: &Graph| -> f64 {
        let mut t = 0.0;
        for (i, &n) in ins.iter().enumerate() {
            t += (1 + (i + 1) % 3) as f64 * g.base(n);
        }
        t
    };
    assert!(near(g.get(s), exact(&g), 1e-12), "initial");
    for r in 1..=500 {
        let i = rng.int(1000) as usize - 1;
        g.set(ins[i], rng.float() * 100.0 - 50.0).unwrap();
        if r % 7 == 0 {
            assert!(near(g.get(s), exact(&g), 1e-10), "after updates");
        }
    }
    assert!(near(g.get(s), exact(&g), 1e-10), "final");
    let st = g.stats();
    assert!(st.deltas > 0 && st.fulls > 0, "expected both delta and full computes");
    ok_check(&g);
}

#[test]
fn edges_link_unlink_set_coef_set_base_remove() {
    let mut g = Graph::with_options(opts(16, 16));
    let (a, b) = (g.input(1.0), g.input(2.0));
    let s = g.sum(10.0);
    g.link(a, s, 3.0).unwrap();
    g.link(b, s, 4.0).unwrap();
    eq(g.get(s), 21.0, "s");
    g.set_coef(a, s, -1.0).unwrap();
    eq(g.get(s), 17.0, "set_coef");
    g.unlink(b, s).unwrap();
    eq(g.get(s), 9.0, "unlink");
    g.set_base(s, 0.0).unwrap();
    eq(g.get(s), -1.0, "set_base");
    g.link(b, s, 1.0).unwrap();
    g.link(b, s, 1.0).unwrap(); // twice: counted twice
    eq(g.get(s), 3.0, "duplicate edge");
    g.unlink(b, s).unwrap();
    eq(g.get(s), 1.0, "one duplicate removed");
    g.remove(a).unwrap();
    eq(g.get(s), 2.0, "removed input");
    let c = g.input(5.0);
    g.link(c, s, 2.0).unwrap();
    eq(g.get(s), 12.0, "reused id");
    ok_check(&g);
    // many dependents, removed from the middle
    let hub = g.input(1.0);
    let mut deps = Vec::new();
    for i in 1..=50 {
        let d = g.sum(0.0);
        g.link(hub, d, i as f64).unwrap();
        deps.push(d);
    }
    for i in (1..=50).step_by(3) {
        g.unlink(hub, deps[i - 1]).unwrap();
    }
    g.set(hub, 2.0).unwrap();
    for i in 1..=50 {
        let want = if (i - 1) % 3 == 0 { 0.0 } else { 2.0 * i as f64 };
        eq(g.get(deps[i - 1]), want, &format!("dependent {}", i));
    }
    ok_check(&g);
}

#[test]
fn cycles_are_refused() {
    let mut g = Graph::new();
    let (a, b, c) = (g.sum(0.0), g.sum(0.0), g.sum(0.0));
    g.link(a, b, 1.0).unwrap();
    g.link(b, c, 1.0).unwrap();
    assert!(g.link(c, a, 1.0).is_err(), "cycle accepted");
    assert!(g.link(a, a, 1.0).is_err(), "self loop accepted");
    ok_check(&g);
    // levels after many relinks stay a valid order
    let x = g.input(1.0);
    g.link(x, a, 1.0).unwrap();
    eq(g.get(c), 1.0, "chain");
    ok_check(&g);
}

#[test]
fn needs_follow_classes_and_edges() {
    let mut g = Graph::new();
    let a = g.input(1.0);
    let s = g.sum(0.0);
    let t = g.sum(0.0);
    g.link(a, s, 1.0).unwrap();
    g.link(s, t, 1.0).unwrap();
    assert_eq!(g.need(s), READ, "read by default");
    g.set_class(t, FRAME).unwrap();
    assert_eq!(g.need(s), FRAME, "s needed by a frame node");
    assert_eq!(g.need(a), FRAME, "a too");
    let u = g.add(Op::Sum, Some(0.0), TICK);
    g.link(s, u, 1.0).unwrap();
    assert_eq!(g.need(s), FRAME, "still frame");
    g.set_class(t, READ).unwrap();
    assert_eq!(g.need(s), TICK, "relaxed to tick (u)");
    g.unlink(s, u).unwrap();
    assert_eq!(g.need(s), READ, "relaxed to read");
    g.get(t);
    g.get(u);
    g.set(a, 5.0).unwrap();
    g.set_class(u, MONTH).unwrap();
    g.link(s, u, 1.0).unwrap();
    g.set_class(t, TICK).unwrap();
    g.mark(1_000_000_000);
    let p = g.pending();
    assert_eq!(p.dirty[TICK as usize - 1], 2, "s and t by the tick");
    assert_eq!(p.dirty[MONTH as usize - 1], 1, "u by the month");
    g.run(TICK, 1_000_000_000);
    assert_eq!(g.pending().total, 1, "u left");
    eq(g.peek(t), 5.0, "t computed");
    assert!(g.is_dirty(u), "u still dirty");
    eq(g.get(u), 5.0, "u on read");
    ok_check(&g);
}

#[test]
fn budgeted_runs_compute_in_level_order() {
    let mut g = Graph::new();
    let a = g.input(1.0);
    let mut prev = a;
    let mut chain = Vec::new();
    for _ in 0..200 {
        let s = g.add(Op::Sum, Some(0.0), TICK);
        g.link(prev, s, 1.0).unwrap();
        chain.push(s);
        prev = s;
    }
    eq(g.get(prev), 1.0, "chain end");
    g.set(a, 2.0).unwrap();
    g.mark(10); // partial marking
    assert!(g.frontier_size() > 0, "expected a partial mark");
    let mut steps = 0;
    while g.pending().total > 0 || g.frontier_size() > 0 {
        g.run(TICK, 7);
        steps += 1;
        assert!(steps <= 1000, "no progress");
        ok_check(&g);
    }
    for (i, &n) in chain.iter().enumerate() {
        eq(g.peek(n), 2.0, &format!("node {}", i + 1));
    }
}

#[test]
fn each_pending_lists_the_invalidations_in_compute_order() {
    let mut g = Graph::new();
    let a = g.input(1.0);
    let s = g.add(Op::Sum, Some(0.0), TICK);
    let t = g.add(Op::Sum, Some(0.0), MONTH);
    g.link(a, s, 1.0).unwrap();
    g.link(s, t, 1.0).unwrap();
    g.flush(READ);
    g.set(a, 2.0).unwrap();
    let mut seen = Vec::new();
    g.each_pending(READ, |n, c, l| seen.push((n, c, l)));
    assert_eq!(seen.len(), 2, "two pending");
    assert_eq!(seen[0].0, s, "s first");
    assert_eq!(seen[0].1, TICK, "s by the tick");
    assert_eq!(seen[1].0, t, "t second");
}

#[test]
fn random_graphs_against_a_naive_evaluation() {
    let seed = env("GRAPH_TEST_SEED", 12345);
    let rounds = env("GRAPH_TEST_ROUNDS", 40);
    let mut rng = Rng::new(seed);
    for r in 1..=rounds {
        let mut g = Graph::with_options(opts(32, 32));
        let mut bounds: HashMap<NodeId, (f64, f64)> = HashMap::new();
        let mut nodes: Vec<NodeId> = Vec::new();
        let mut inputs: Vec<NodeId> = Vec::new();
        let add_random = |g: &mut Graph,
                              rng: &mut Rng,
                              nodes: &mut Vec<NodeId>,
                              inputs: &mut Vec<NodeId>,
                              bounds: &mut HashMap<NodeId, (f64, f64)>| {
            let kind = rng.int(10);
            let n = if kind <= 3 {
                let n = g.input(rng.range(-5, 5) as f64);
                inputs.push(n);
                n
            } else if kind <= 6 {
                g.sum(rng.range(-3, 3) as f64)
            } else if kind == 7 {
                g.product(1.0)
            } else if kind == 8 {
                let lo = rng.range(-5, 0) as f64;
                let hi = lo + rng.range(0, 10) as f64;
                let n = g.clamp(lo, hi, 0.0, READ);
                bounds.insert(n, (lo, hi));
                n
            } else if kind == 9 {
                if rng.int(2) == 1 {
                    g.min(100.0)
                } else {
                    g.max(-100.0)
                }
            } else {
                g.func(test_func, READ)
            };
            nodes.push(n);
            if rng.int(4) == 1 {
                g.set_class(n, rng.range(1, 5) as u8).unwrap();
            }
        };
        for _ in 0..60 {
            add_random(&mut g, &mut rng, &mut nodes, &mut inputs, &mut bounds);
        }
        let random_link = |g: &mut Graph, rng: &mut Rng, nodes: &Vec<NodeId>| {
            let u = nodes[rng.int(nodes.len() as i64) as usize - 1];
            let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
            if g.alive(u) && g.alive(v) && g.op(v) != Op::Input && u != v {
                let coef = [1.0, 1.0, 2.0, -1.0, 0.5][rng.int(5) as usize - 1];
                if g.op(v) == Op::Product && g.nin(v) >= 3 {
                    return;
                }
                let _ = g.link(u, v, coef);
            }
        };
        for _ in 0..120 {
            random_link(&mut g, &mut rng, &nodes);
        }
        let compare = |g: &mut Graph, nodes: &Vec<NodeId>, bounds: &HashMap<NodeId, (f64, f64)>, what: &str| {
            let mut memo = HashMap::new();
            for &n in nodes {
                if g.alive(n) {
                    let want = naive(g, n, &mut memo, bounds);
                    let got = g.get(n);
                    assert!(
                        near(got, want, 1e-7),
                        "round {}, {}: node {} ({}): got {:.17e}, want {:.17e}",
                        r,
                        what,
                        n,
                        g.op(n).name(),
                        got,
                        want
                    );
                }
            }
            ok_check(g);
        };
        compare(&mut g, &nodes, &bounds, "initial");
        for step in 1..=80 {
            let what = rng.int(12);
            if what <= 4 && !inputs.is_empty() {
                let u = inputs[rng.int(inputs.len() as i64) as usize - 1];
                if g.alive(u) && g.op(u) == Op::Input {
                    let x = rng.range(-10, 10) as f64 + rng.float();
                    g.set(u, x).unwrap();
                }
            } else if what <= 6 {
                random_link(&mut g, &mut rng, &nodes);
            } else if what == 7 {
                let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
                if g.alive(v) && g.nin(v) > 0 {
                    let k = rng.range(0, g.nin(v) as i64 - 1) as usize;
                    g.unlink(g.in_node(v, k), v).unwrap();
                }
            } else if what == 8 {
                let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
                if g.alive(v) && g.nin(v) > 0 {
                    let k = rng.range(0, g.nin(v) as i64 - 1) as usize;
                    g.set_coef(g.in_node(v, k), v, rng.range(-3, 3) as f64).unwrap();
                }
            } else if what == 9 {
                let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
                if g.alive(v) && g.op(v) != Op::Func {
                    g.set_base(v, rng.range(-4, 4) as f64).unwrap();
                }
            } else if what == 10 {
                let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
                if g.alive(v) {
                    g.set_class(v, rng.range(1, 5) as u8).unwrap();
                }
            } else if what == 11 {
                let v = nodes[rng.int(nodes.len() as i64) as usize - 1];
                if g.alive(v) && rng.int(3) == 1 {
                    g.remove(v).unwrap();
                    bounds.remove(&v);
                } else {
                    add_random(&mut g, &mut rng, &mut nodes, &mut inputs, &mut bounds);
                }
            } else {
                g.mark(rng.range(0, 20) as u64);
                g.run(rng.range(1, 5) as u8, rng.range(0, 30) as u64);
            }
            if step % 10 == 0 {
                compare(&mut g, &nodes, &bounds, &format!("step {}", step));
            }
        }
        compare(&mut g, &nodes, &bounds, "end");
    }
}

#[test]
fn yield_hook_is_called() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    let count = Arc::new(AtomicU64::new(0));
    let c2 = count.clone();
    let mut g = Graph::with_options(opts(16, 16));
    g.set_yield(Some(Box::new(move |_what| {
        c2.fetch_add(1, Ordering::Relaxed);
    })));
    let a = g.input(1.0);
    let mut prev = a;
    for _ in 0..100 {
        let s = g.sum(0.0);
        g.link(prev, s, 1.0).unwrap();
        prev = s;
    }
    eq(g.get(prev), 1.0, "chain");
    assert!(count.load(Ordering::Relaxed) > 100, "the hook ran at the graph's points");
}

// modifiers -------------------------------------------------------------------------------------

#[test]
fn modifier_tree_sources_links_categories_scale() {
    let mut defs = Definitions::new();
    let n = defs
        .read_log(
            &[
                "[16:33:13][modifier.cpp:2274]: ",
                " == MODIFIER DOCUMENTATION ==",
                "- ship_fire_rate_mult, Category: Ships",
                "- country_unity_produces_mult, Category: Countries",
                "- pop_happiness, Category: Pops",
                "- planet_miners_minerals_produces_mult, Category: AI Economy, Colony",
            ]
            .join("\n"),
        )
        .unwrap();
    assert_eq!(n, 4, "definitions read");
    assert_eq!(defs.categories("ship_fire_rate_mult".into()), 16508, "Ships mask");
    assert_eq!(defs.categories("planet_miners_minerals_produces_mult".into()), 16777216 + 1073741824, "two labels");
    let ships = defs.mask(&["Ships"]).unwrap() as i64;
    let mut tree = Tree::new(Graph::new(), defs);
    let country = tree.holder("country", 1);
    let fleet = tree.holder("fleet", 1);
    let ship = tree.holder("ship", 1);
    tree.link(fleet, country, 1.0, None).unwrap();
    tree.link(ship, fleet, 1.0, Some(ships)).unwrap();
    tree.add(country, "tech", &[("ship_fire_rate_mult".into(), 0.1), ("country_unity_produces_mult".into(), 0.2)]);
    tree.add(fleet, "admiral", &[("ship_fire_rate_mult".into(), 0.05)]);
    tree.add(ship, "component", &[("ship_fire_rate_mult".into(), 0.25)]);
    assert_eq!(tree.g.count().0, 0, "no node before a read");
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.4, "ship fire rate");
    assert_eq!(tree.g.count().0, 3, "three nodes: ship, fleet, country");
    eq(tree.get(ship, "country_unity_produces_mult".into()), 0.0, "a country modifier does not reach the ship");
    eq(tree.get(fleet, "country_unity_produces_mult".into()), 0.2, "it reaches the fleet (mask all)");
    tree.add(country, "tech", &[("ship_fire_rate_mult".into(), 0.3)]); // replaces the source
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.6, "replaced source");
    tree.remove(fleet, "admiral");
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.55, "removed source");
    tree.set_scale(ship, fleet, 0.5).unwrap();
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.4, "scaled parent");
    // the ship moves to another fleet of another country
    let country2 = tree.holder("country", 2);
    let fleet2 = tree.holder("fleet", 2);
    tree.link(fleet2, country2, 1.0, None).unwrap();
    tree.add(country2, "tech", &[("ship_fire_rate_mult".into(), 1.0)]);
    tree.unlink(ship, fleet);
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.25, "unlinked");
    tree.link(ship, fleet2, 1.0, Some(ships)).unwrap();
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 1.25, "relinked");
    tree.destroy(country2);
    eq(tree.get(ship, "ship_fire_rate_mult".into()), 0.25, "country destroyed");
    ok_check(&tree.g);
}

#[test]
fn modifier_tree_a_change_marks_only_its_type_below_it() {
    let mut tree = Tree::new(Graph::new(), Definitions::new());
    let country = tree.holder("country", 1);
    let mut ships = Vec::new();
    for i in 1..=100 {
        let fleet = tree.holder("fleet", i);
        tree.link(fleet, country, 1.0, None).unwrap();
        let ship = tree.holder("ship", i);
        tree.link(ship, fleet, 1.0, None).unwrap();
        tree.get(ship, "a".into());
        tree.get(ship, "b".into());
        ships.push(ship);
    }
    tree.add(country, "edict", &[("a".into(), 1.0)]);
    tree.g.mark(1_000_000_000);
    assert_eq!(tree.g.pending().total, 201, "country a, 100 fleets a, 100 ships a");
    eq(tree.get(ships[49], "a".into()), 1.0, "ship a");
    eq(tree.get(ships[49], "b".into()), 0.0, "ship b untouched");
    ok_check(&tree.g);
}

#[test]
fn modifier_tree_fixed_point_links() {
    let mut defs = Definitions::new();
    defs.read_log("- a, Category: Ships\n- b, Category: Countries\n").unwrap();
    let ships = defs.mask(&["Ships"]).unwrap() as i64;
    let mut tree = Tree::new(Graph::new(), defs);
    let parent = tree.holder("country", 1);
    let child = tree.holder("pop", 1);
    tree.add(parent, "x", &[("a".into(), 3.0), ("b".into(), -3.0)]);
    tree.link_fixed(child, parent, Some(50000.0), None); // half, truncated toward zero
    eq(tree.get(child, "a".into()), 1.0, "trunc(1.5)");
    eq(tree.get(child, "b".into()), -1.0, "trunc(-1.5)");
    tree.add(parent, "x", &[("a".into(), 7.0), ("b".into(), -7.0)]);
    eq(tree.get(child, "a".into()), 3.0, "trunc(3.5) after a change");
    eq(tree.get(child, "b".into()), -3.0, "trunc(-3.5) after a change");
    tree.link_fixed(child, parent, Some(100000.0), Some(ships)); // the same parent again, ship types only
    eq(tree.get(child, "a".into()), 10.0, "both links");
    eq(tree.get(child, "b".into()), -3.0, "the second link filters b out");
    tree.unlink(child, parent);
    eq(tree.get(child, "a".into()), 0.0, "unlink removes both");
    assert_eq!(tree.get_holder(child).unwrap().parents.len(), 0, "no link left");
    ok_check(&tree.g);
}

fn folder_of(files: &[(&str, &str)]) -> Folders {
    let mut f = Folders::default();
    for (name, text) in files {
        let defs = minipdx::parse(text)
            .into_iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                stellar_graph::script::Item::Pair { key, value: stellar_graph::script::Value::Block(block), .. } => {
                    Some(Definition { key, block, file: format!("{}/00.txt", name), line: i as u32 + 1 })
                }
                _ => None,
            })
            .collect();
        f.folders.insert(name.to_string(), defs);
    }
    f
}

#[test]
fn modifier_types_made_from_the_databases() {
    let folder = folder_of(&[
        ("common/strategic_resources", "energy = { }\nminerals = { }"),
        (
            "common/economic_categories",
            r#"
            planet_miners = {
                generate_mult_modifiers = { produces }
                generate_add_modifiers = { produces upkeep }
                modifier_category = colony
            }
            ships = {
                generate_mult_modifiers = { upkeep }
                triggered_cost_modifier = { key = ship_early modifier_types = { mult } }
                modifier_category = ship
                triggered_cost_modifier = { key = ship_colonizer modifier_types = { mult add } }
            }"#,
        ),
        ("common/pop_jobs", "miner = { } telepath = { can_be_automated = no }"),
    ]);
    let mut defs = Definitions::game(&folder).unwrap();
    let mut cats = |name: &str| if defs.find(name).is_some() { defs.categories(name.into()) } else { 0 };
    let (ai, colony, ships) = (16777216, 1073741824, 16508);
    assert_eq!(cats("planet_miners_energy_produces_add"), ai + colony, "an add type, its category");
    assert_eq!(cats("planet_miners_minerals_upkeep_add"), ai + colony, "upkeep add");
    assert_eq!(cats("planet_miners_produces_mult"), ai + colony, "the category's own mult");
    assert_eq!(cats("planet_miners_energy_upkeep_mult"), 0, "no upkeep mult");
    assert_eq!(cats("ships_energy_upkeep_mult"), ai + ships, "ships");
    assert_eq!(cats("ship_early_energy_cost_mult"), ai + 524288, "triggered before the modifier category");
    assert_eq!(cats("ship_colonizer_cost_mult"), ai + ships, "triggered after it");
    assert_eq!(cats("ship_colonizer_minerals_cost_add"), ai + ships, "triggered add");
    assert_eq!(cats("job_miner_automated_workforce_mult"), colony, "a job");
    assert_eq!(cats("job_telepath_automated_workforce_mult"), 0, "a job that cannot be automated");
    assert_eq!(cats("pop_telepath_workforce_mult"), 2, "its pop type");
    assert_eq!(cats("shipsize_corvette_hull_add"), 0, "no ship sizes");
    assert_eq!(cats("blank_modifier"), 2, "a type defined in code");
    // the order: a triggered modifier where it is declared, the category's own at its end
    let at: HashMap<String, usize> =
        modifier_types::generate(&folder).into_iter().enumerate().map(|(i, (n, _))| (n, i)).collect();
    assert!(at["ship_early_cost_mult"] < at["ships_energy_upkeep_mult"], "triggered first");
    assert_eq!(at["ship_colonizer_energy_cost_add"] + 1, at["ship_colonizer_energy_cost_mult"], "add, then mult");
    assert!(at["planet_miners_energy_upkeep_add"] < at["planet_miners_minerals_produces_add"], "per resource, every kind");
}

const CAPTURE_ROWS: [&str; 7] = [
    "id\tcategory\towner\tinvalid\tvalues\tparts\tchildren\tdepth\tcategories",
    "1\tCountry\t0\t0\ta=100,b=300\t100000|-1|a=100,b=300\t2,4,6\t1\t-1",
    "2\tFleet\t10\t0\ta=100,b=300\t100000|-1|a=100,b=300\t3\t1\t-1",
    "3\tShip\t20\t0\ta=150\t100000|16508|a=100,b=300;100000|-1|a=50\t\t1\t-1",
    "4\tPopGroup\t30\t0\ta=33,b=99,c=-1\t33333|-1|a=100,b=300;50000|-1|c=-3\t\t1\t-1",
    "5\tShip\t21\t0\ta=150\t100000|16508|a=100,b=300;100000|-1|a=50\t\t1\t-1",
    "6\tFleet\t11\t0\ta=100,b=300\t100000|-1|a=100,b=300\t5\t1\t-1",
];

#[test]
fn nodes_a_capture_rebuilt_from_its_parts() {
    let log = "- a, Category: Ships\n- b, Category: Countries\n- c, Category: Pops\n";
    for children in [true, false] {
        let text = if children {
            CAPTURE_ROWS.join("\n")
        } else {
            // the last three columns dropped
            CAPTURE_ROWS.iter().map(|r| r.split('\t').take(6).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n")
        };
        let snap = nodes::read_capture(&text);
        assert_eq!(snap.has_children, children, "children read");
        let mut defs = Definitions::new();
        defs.read_log(log).unwrap();
        let mut mirror = Mirror::build(Graph::new(), defs, &snap);
        mirror.materialize();
        let report = mirror.compare(&snap);
        assert_eq!(report.all.exact_nodes, 6, "{}", nodes::format_report(&report));
        assert_eq!(mirror.stats.local_parts, 4, "the country's, the two ships' own, the pop group's own");
        let h = |m: &Mirror, id: u64| m.find(id).unwrap();
        if children {
            let p = mirror.tree.get_holder(h(&mirror, 5)).unwrap().parents[0].parent;
            assert_eq!(mirror.tree.get_holder(p).unwrap().key, 6, "ship 5 reads fleet 6 (the children say so)");
            assert_eq!(mirror.stats.ambiguous, 0, "nothing guessed");
        } else {
            assert!(mirror.stats.ambiguous > 0, "fleets with the same values: a guess");
        }
        // a technology on the country: both ships, the pop group at a third, truncated
        let c = h(&mirror, 1);
        mirror.tree.add(c, "tech", &[("a".into(), 1000.0)]);
        let (s3, s5, p4) = (h(&mirror, 3), h(&mirror, 5), h(&mirror, 4));
        eq(mirror.tree.get(s3, "a".into()), 1150.0, "ship 3");
        eq(mirror.tree.get(s5, "a".into()), 1150.0, "ship 5");
        eq(mirror.tree.get(p4, "a".into()), 366.0, "trunc(1100 * 0.33333)");
        eq(mirror.tree.get(s3, "b".into()), 0.0, "the ship's filter keeps b out");
        ok_check(&mirror.tree.g);
    }
}

fn capture_text(country_a: i64, ship3_fleet: u64) -> String {
    let f = country_a;
    let extra = if f != 100 { format!(";100000|-1|a={}", f - 100) } else { String::new() };
    [
        "id\tcategory\towner\tinvalid\tvalues\tparts\tchildren\tdepth\tcategories".to_string(),
        format!("1\tCountry\t0\t0\ta={},b=300\t100000|-1|a=100,b=300{}\t2,4,6\t1\t-1", f, extra),
        format!("2\tFleet\t10\t0\ta={f},b=300\t100000|-1|a={f},b=300\t{}\t1\t-1", if ship3_fleet == 2 { "3" } else { "" }),
        format!("3\tShip\t20\t0\ta={}\t100000|16508|a={f},b=300;100000|-1|a=50\t\t1\t-1", f + 50),
        format!(
            "4\tPopGroup\t30\t0\ta={},b=99,c=-1\t33333|-1|a={f},b=300;50000|-1|c=-3\t\t1\t-1",
            nodes::fixed_scale(f as f64, 33333.0)
        ),
        format!("5\tShip\t21\t0\ta={}\t100000|16508|a={f},b=300;100000|-1|a=50\t\t1\t-1", f + 50),
        format!("6\tFleet\t11\t0\ta={f},b=300\t100000|-1|a={f},b=300\t{}\t1\t-1", if ship3_fleet == 6 { "3,5" } else { "5" }),
    ]
    .join("\n")
}

#[test]
fn nodes_passes_of_the_game_given_to_the_mirror() {
    let mut defs = Definitions::new();
    defs.read_log("- a, Category: Ships\n- b, Category: Countries\n- c, Pops\n").unwrap();
    let mut mirror = Mirror::build(Graph::new(), defs, &nodes::read_capture(&capture_text(100, 2)));
    mirror.materialize();
    // the parents as the shadow reads them after a pass: values only
    let values_only = |snap: &nodes::Snapshot| -> HashMap<u64, Vec<nodes::CaptureNode>> {
        let (ps, _) = nodes::parents(snap);
        ps.into_iter()
            .map(|(c, list)| {
                let l = list
                    .into_iter()
                    .map(|i| {
                        let p = &snap.nodes[i];
                        nodes::CaptureNode::new(p.id, &p.category, p.values.clone(), Vec::new())
                    })
                    .collect();
                (c, l)
            })
            .collect()
    };
    // pass 1: a technology (+1000 a) on the country; the game recomputes everything below it
    let snap = nodes::read_capture(&capture_text(1100, 2));
    let parents = values_only(&snap);
    let (mut roots, mut relinked) = (0, 0);
    for n in &snap.nodes {
        let ps: Vec<&nodes::CaptureNode> = parents.get(&n.id).map(|l| l.iter().collect()).unwrap_or_default();
        let (own, links) = mirror.assign(n, Some(&ps));
        roots += own as u32;
        relinked += links as u32;
    }
    assert_eq!(roots, 1, "one root: the country");
    assert_eq!(relinked, 0, "no link changed");
    mirror.forget_types();
    let report = mirror.compare(&snap);
    assert_eq!(report.all.exact_nodes, 6, "{}", nodes::format_report(&report));
    // pass 2: ship 3 moves to fleet 6 (the game recomputes the ship only)
    let snap = nodes::read_capture(&capture_text(1100, 6));
    let parents = values_only(&snap);
    let ship = snap.nodes.iter().find(|n| n.id == 3).unwrap();
    let ps: Vec<&nodes::CaptureNode> = parents[&3].iter().collect();
    let (own, links) = mirror.assign(ship, Some(&ps));
    assert!(!own, "the ship's own parts did not change");
    assert!(links, "relinked");
    let h3 = mirror.find(3).unwrap();
    let p = mirror.tree.get_holder(h3).unwrap().parents[0].parent;
    assert_eq!(mirror.tree.get_holder(p).unwrap().key, 6, "ship 3 reads fleet 6 now");
    mirror.forget_types();
    let report = mirror.compare(&snap);
    assert_eq!(report.all.exact_nodes, 6, "{}", nodes::format_report(&report));
    ok_check(&mirror.tree.g);
}

#[test]
fn nodes_capture_round_trip() {
    let snap = nodes::read_capture(&CAPTURE_ROWS.join("\n"));
    let again = nodes::read_capture(&nodes::format_capture(&snap));
    assert_eq!(snap, again);
}

// economy -----------------------------------------------------------------------------------------

fn set(words: &[&str]) -> std::collections::HashSet<String> {
    words.iter().map(|s| s.to_string()).collect()
}

#[test]
fn economy_the_games_formula() {
    let mut tree = Tree::new(Graph::new(), Definitions::new());
    let mut cats = Categories::new();
    cats.add("planet_jobs", Category { add: set(&["produces"]), mult: set(&["produces", "upkeep"]), ..Default::default() });
    cats.add(
        "planet_miners",
        Category {
            parent: Some("planet_jobs".into()),
            add: set(&["produces", "upkeep"]),
            mult: set(&["produces"]),
            triggered: vec![Triggered {
                table: "produces".into(),
                key: Some("miners_gestalt".into()),
                mult: true,
                add: true,
                trigger: None,
            }],
            ..Default::default()
        },
    );
    assert_eq!(cats.generated("planet_miners", &["energy", "minerals"]).len(), 12, "generated names");
    assert_eq!(cats.chain("planet_miners").len(), 2, "chain");
    let mut eco = Economy::new(cats, vec!["energy".into(), "minerals".into()], None);
    let country = tree.holder("country", 1);
    let colony = tree.holder("colony", 1);
    tree.link(colony, country, 1.0, None).unwrap();
    let spec = UnitSpec {
        category: "planet_miners".into(),
        tables: vec![
            ("produces".into(), vec![Block { values: vec![("minerals".into(), 4.0)], trigger: None }]),
            ("upkeep".into(), vec![Block { values: vec![("energy".into(), 1.0)], trigger: None }]),
        ],
    };
    let miner = eco.unit(&mut tree, colony, &spec, Some(3.0)); // 3 bulk units of workforce
    let out = miner.get("produces", "minerals").unwrap();
    eq(tree.g.get(out), 12.0, "no modifiers");
    tree.add(country, "edict", &[("planet_miners_produces_mult".into(), 0.1), ("planet_jobs_minerals_produces_mult".into(), 0.2)]);
    eq(tree.g.get(out), 12.0 * 1.3, "mults of the chain");
    tree.add(colony, "building", &[("planet_miners_minerals_produces_add".into(), 1.0)]);
    eq(tree.g.get(out), 3.0 * 5.0 * 1.3, "own add");
    tree.add(colony, "parent_add", &[("planet_jobs_minerals_produces_add".into(), 5.0)]);
    eq(tree.g.get(out), 3.0 * 5.0 * 1.3, "the parent's add is not used");
    tree.add(country, "malus", &[("planet_jobs_produces_mult".into(), -3.0)]);
    eq(tree.g.get(out), 3.0 * 5.0 * 0.1, "clamped at -0.9");
    tree.remove(country, "malus");
    tree.add(colony, "gestalt", &[("miners_gestalt_produces_mult".into(), 0.5), ("miners_gestalt_minerals_produces_add".into(), 2.0)]);
    eq(tree.g.get(out), 3.0 * 5.0 * 1.3, "triggered terms off");
    let trig = eco.trigger(&mut tree, colony, "planet_miners", 1);
    tree.g.set(trig, 1.0).unwrap();
    eq(tree.g.get(out), 3.0 * 7.0 * 1.8, "triggered terms on");
    eco.set_scale(&mut tree, &miner, 1.0);
    eq(tree.g.get(out), 7.0 * 1.8, "scale");
    eq(tree.g.get(miner.get("upkeep", "energy").unwrap()), 1.0, "upkeep");
    ok_check(&tree.g);
}

#[test]
fn economy_triggered_resource_blocks_and_totals() {
    let mut tree = Tree::new(Graph::new(), Definitions::new());
    let mut cats = Categories::new();
    cats.add("planet_farmers", Category { mult: set(&["produces"]), ..Default::default() });
    let mut eco = Economy::new(cats, vec!["food".into()], None);
    let colony = tree.holder("colony", 1);
    let swap = tree.g.input(0.0);
    let spec = UnitSpec {
        category: "planet_farmers".into(),
        tables: vec![(
            "produces".into(),
            vec![
                Block { values: vec![("food".into(), 6.0)], trigger: None },
                Block { values: vec![("food".into(), -2.0)], trigger: Some(swap) },
            ],
        )],
    };
    let farmer = eco.unit(&mut tree, colony, &spec, Some(2.0));
    let total = eco.total(&mut tree, Some(MONTH));
    tree.g.link(farmer.get("produces", "food").unwrap(), total, 1.0).unwrap();
    eq(tree.g.get(total), 12.0, "untriggered");
    tree.g.set(swap, 1.0).unwrap();
    eq(tree.g.get(total), 8.0, "triggered block");
    tree.add(colony, "x", &[("planet_farmers_produces_mult".into(), 0.5)]);
    eq(tree.g.get(total), 12.0, "mult");
    ok_check(&tree.g);
}

#[test]
fn economy_categories_read_from_script() {
    let mut cats = Categories::new();
    let n = cats.read(&minipdx::parse(
        r#"planet_jobs = { generate_mult_modifiers = { produces upkeep } }
           planet_miners = { parent = planet_jobs modifier_category = colony hidden = yes
               generate_add_modifiers = { produces }
               triggered_produces_modifier = { key = gestalt modifier_types = { mult add } trigger = { always = yes } } }"#,
    ));
    assert_eq!(n, 2);
    let m = cats.get("planet_miners").unwrap();
    assert_eq!(m.parent.as_deref(), Some("planet_jobs"));
    assert_eq!(m.hidden, Some(true));
    assert_eq!(m.triggered.len(), 1);
    assert!(m.triggered[0].add && m.triggered[0].mult && m.triggered[0].trigger.is_some());
    assert_eq!(cats.chain("planet_miners").len(), 2);
}

// schedule ----------------------------------------------------------------------------------------

use std::sync::{Arc, Mutex};

fn fake_clock() -> (Arc<Mutex<f64>>, Box<dyn FnMut() -> f64 + Send + Sync>) {
    let t = Arc::new(Mutex::new(0.0));
    let t2 = t.clone();
    (t, Box::new(move || *t2.lock().unwrap()))
}

#[test]
fn schedule_work_spread_over_frames_before_its_deadline() {
    let mut g = Graph::new();
    let (t, clock) = fake_clock();
    let mut s = Scheduler::new(SOptions { fps: 10.0, budget: 0.0, tick: Some(1.0), clock: Some(clock), chunk: 1, ..Default::default() });
    // 100 TICK nodes, 100 MONTH nodes, 10 FRAME nodes, 50 READ nodes behind one input
    let a = g.input(0.0);
    let mut make = |g: &mut Graph, k: usize, c: u8| -> Vec<NodeId> {
        (1..=k)
            .map(|i| {
                let n = g.add(Op::Sum, Some(0.0), c);
                g.link(a, n, i as f64).unwrap();
                n
            })
            .collect()
    };
    let _tick_nodes = make(&mut g, 100, TICK);
    let _month_nodes = make(&mut g, 100, MONTH);
    let _frame_nodes = make(&mut g, 10, FRAME);
    let read_nodes = make(&mut g, 50, READ);
    g.flush(READ);
    s.after_tick(&mut g); // a tick just ended at t = 0
    g.set(a, 1.0).unwrap();
    s.after_tick(&mut g);
    *t.lock().unwrap() = 0.0;
    // the next tick is 1 s away: 10 frames; each frame takes ~1/10 of the tick work
    s.frame(&mut g);
    assert_eq!(g.pending().dirty[FRAME as usize - 1], 0, "frame nodes done in the first frame");
    let left = g.dirty_count(TICK);
    assert!((80..=95).contains(&left), "expected about 90 tick nodes left after one frame, got {}", left);
    for _ in 0..8 {
        *t.lock().unwrap() += 0.1;
        s.frame(&mut g);
    }
    let before = g.dirty_count(TICK);
    *t.lock().unwrap() = 0.95;
    s.frame(&mut g);
    assert_eq!(g.dirty_count(TICK), 0, "tick work done by the last frame ({} left before)", before);
    assert_eq!(s.before_tick(&mut g), 0, "nothing left for the barrier");
    assert!(g.dirty_count(MONTH) > 0, "month work should still be pending (spread over the month)");
    assert_eq!(g.pending().dirty[READ as usize - 1], 50, "read nodes never computed");
    eq(g.get(read_nodes[6]), 7.0, "read node on read");
    ok_check(&g);
}

#[test]
fn schedule_paused_the_barrier_day_and_month() {
    let mut g = Graph::new();
    let (_t, clock) = fake_clock();
    let mut s = Scheduler::new(SOptions { fps: 60.0, budget: 0.0, tick: None, clock: Some(clock), ..Default::default() });
    let a = g.input(0.0);
    let (tickn, dayn, monthn) = (
        g.add(Op::Sum, Some(0.0), TICK),
        g.add(Op::Sum, Some(0.0), stellar_graph::DAY),
        g.add(Op::Sum, Some(0.0), MONTH),
    );
    for n in [tickn, dayn, monthn] {
        g.link(a, n, 1.0).unwrap();
    }
    g.flush(READ);
    g.set(a, 1.0).unwrap();
    s.after_tick(&mut g);
    s.frame(&mut g); // paused, no budget: nothing
    assert_eq!(g.pending().total, 3, "nothing done while paused without budget");
    s.set_date(29, 9); // the next tick ends the month
    assert_eq!(s.before_tick(&mut g), 3, "the barrier does all three");
    s.set_date(0, 0);
    g.set(a, 2.0).unwrap();
    s.after_tick(&mut g);
    assert_eq!(s.before_tick(&mut g), 1, "a plain tick: the tick node only");
    assert_eq!(g.pending().total, 2, "day and month left");
    let p = s.plan(&g, None);
    assert_eq!(p.shares[TICK as usize - 1].frames, f64::INFINITY, "paused: no tick deadline");
    ok_check(&g);
}

// threads -----------------------------------------------------------------------------------------

#[test]
fn a_flushed_tree_is_read_from_worker_threads() {
    let mut tree = Tree::new(Graph::new(), Definitions::new());
    let country = tree.holder("country", 1);
    let mut ships = Vec::new();
    for i in 0..64 {
        let s = tree.holder("ship", i);
        tree.link(s, country, 1.0, None).unwrap();
        tree.add(s, "own", &[("a".into(), i as f64)]);
        tree.node(s, "a".into());
        ships.push(s);
    }
    tree.add(country, "edict", &[("a".into(), 1000.0)]);
    tree.g.flush(READ);
    let a = tree.defs.find("a").unwrap();
    let tree = &tree;
    let sums: Vec<f64> = std::thread::scope(|sc| {
        let hs: Vec<_> = ships
            .chunks(16)
            .map(|chunk| sc.spawn(move || chunk.iter().map(|&s| tree.peek(s, a).unwrap()).sum::<f64>()))
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    eq(sums.iter().sum(), 64.0 * 1000.0 + (0..64).sum::<i32>() as f64, "values read on four threads");
}

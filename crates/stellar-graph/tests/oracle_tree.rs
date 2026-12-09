//! The oracle of the modifier tree: random holders, links (scaled and fixed point), scales,
//! sources, destroys and reads, driven through the Lua tree (`stellar.graph.modifiers` in LuaJIT)
//! and the Rust tree, every result and value read compared bit for bit. Node ids are not compared:
//! the Lua makes a link's parent nodes in `pairs` order, the Rust in the order the types were made.
//!
//!   ORACLE_SEED=1 ORACLE_ROUNDS=100 cargo test --release --test oracle_tree

mod common;
mod oracle;

use common::Rng;
use mlua::{Function, Table};
use stellar_graph::core::Graph;
use stellar_graph::modifiers::{Definitions, Tree};
use stellar_graph::HolderId;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

const NTYPES: usize = 24;
const NSLOTS: usize = 40;
const KINDS: [&str; 3] = ["country", "fleet", "ship"];
const CATS: [i32; 7] = [256, 128, 16, 2048, 0, 256 | 128, 16 | 4096];
const MASKS: [i64; 5] = [-1, 256, 128 | 16, 16508, 2048];
// -2: nil
const MULTS: [f64; 5] = [-2.0, 100000.0, 50000.0, 150000.0, 33333.0];
const FILTERS: [i64; 5] = [-2, 0, -1, 128, 16];

const DRIVER: &str = r#"
local core = require("stellar.graph.core")
local modifiers = require("stellar.graph.modifiers")
local KINDS = { "country", "fleet", "ship" }
local function opt(x) if x == -2 then return nil end return x end
return function(cats, ops)
    local defs = modifiers.definitions()
    for i = 1, #cats do defs:add("t" .. i, cats[i]) end
    local g = core.new()
    local tree = modifiers.new(g, defs)
    local slots = {}
    local out, n = {}, 0
    local function put(x) n = n + 1; out[n] = x end
    for i = 1, #ops do
        local o = ops[i]
        local k = o[1]
        if k == 1 then
            local s = o[2]
            slots[s] = tree:holder(KINDS[s % 3 + 1], s)
        elseif k == 2 then
            local ok = pcall(tree.link, tree, slots[o[2]], slots[o[3]], o[4], o[5])
            put(ok and 1 or -1)
        elseif k == 3 then
            tree:link_fixed(slots[o[2]], slots[o[3]], opt(o[4]), opt(o[5]))
        elseif k == 4 then
            put(tree:unlink(slots[o[2]], slots[o[3]]) and 1 or 0)
        elseif k == 5 then
            local ok, r = pcall(tree.set_scale, tree, slots[o[2]], slots[o[3]], o[4])
            put(ok and (r and 1 or 0) or -1)
        elseif k == 6 then
            local values = {}
            for j = 4, #o, 2 do values["t" .. o[j]] = o[j + 1] end
            tree:add(slots[o[2]], "s" .. o[3], values)
        elseif k == 7 then
            put(tree:remove(slots[o[2]], "s" .. o[3]) and 1 or 0)
        elseif k == 8 then
            put(tree:get(slots[o[2]], "t" .. o[3]))
        elseif k == 9 then
            tree:destroy(slots[o[2]])
            slots[o[2]] = nil
        elseif k == 10 then
            put(tree:local_value(slots[o[2]], "t" .. o[3]))
        elseif k == 11 then
            put(tree.nholders); put(tree.nnodes); put(g:stats().nodes); put(g:stats().edges)
        end
    end
    g:free()
    return out
end
"#;

struct Round {
    ops: Vec<Vec<f64>>,
    out: Vec<f64>,
    labels: Vec<String>,
}

impl Round {
    fn put(&mut self, x: f64, l: String) {
        self.out.push(x);
        self.labels.push(l);
    }
}

fn opt_f(x: f64) -> Option<f64> {
    (x != -2.0).then_some(x)
}

fn opt_i(x: i64) -> Option<i64> {
    (x != -2).then_some(x)
}

fn value(rng: &mut Rng) -> f64 {
    match rng.int(4) {
        1 => rng.range(-200000, 200000) as f64,
        2 => rng.range(-10, 10) as f64 * 0.25,
        3 => rng.range(-100, 100) as f64 + rng.float(),
        _ => (rng.range(-1000, 1000) as f64) * 0.1,
    }
}

fn round(rng: &mut Rng, cats: &[i32]) -> Round {
    let mut defs = Definitions::new();
    for (i, &c) in cats.iter().enumerate() {
        defs.add(&format!("t{}", i + 1), Some(c));
    }
    let mut tree = Tree::new(Graph::new(), defs);
    let mut slots: Vec<Option<HolderId>> = vec![None; NSLOTS];
    // per child slot, the parent slots it is linked to (a pair may repeat: link_fixed)
    let mut links: Vec<Vec<usize>> = vec![Vec::new(); NSLOTS];
    let mut r = Round { ops: Vec::new(), out: Vec::new(), labels: Vec::new() };
    let steps = rng.range(150, 600);
    let live = |slots: &Vec<Option<HolderId>>| -> Vec<usize> { (0..NSLOTS).filter(|&s| slots[s].is_some()).collect() };
    for step in 0..steps {
        let what = if step < 12 { 1 } else { rng.int(20) };
        let l = live(&slots);
        let pick = |rng: &mut Rng, l: &Vec<usize>| l[rng.int(l.len() as i64) as usize - 1];
        match what {
            1 | 2 => {
                let s = rng.range(0, NSLOTS as i64 - 1) as usize;
                if slots[s].is_some() {
                    continue;
                }
                r.ops.push(vec![1.0, s as f64]);
                slots[s] = Some(tree.holder(KINDS[s % 3], s as u64));
            }
            3..=5 if l.len() >= 2 => {
                // parents have the lower slot: no cycles
                let (a, b) = (pick(rng, &l), pick(rng, &l));
                if a == b {
                    continue;
                }
                let (child, parent) = (a.max(b), a.min(b));
                let (c, p) = (slots[child].unwrap(), slots[parent].unwrap());
                if rng.int(3) == 1 {
                    let mult = MULTS[rng.int(5) as usize - 1];
                    let filter = FILTERS[rng.int(5) as usize - 1];
                    // a plain link twice on a pair would be two edges of one pair in the graph
                    let plain = mult == -2.0 || mult == 100000.0;
                    if links[child].contains(&parent) && (plain || rng.int(2) == 1) {
                        continue;
                    }
                    r.ops.push(vec![3.0, child as f64, parent as f64, mult, filter as f64]);
                    tree.link_fixed(c, p, opt_f(mult), opt_i(filter));
                    links[child].push(parent);
                } else {
                    if links[child].contains(&parent) && rng.int(4) != 1 {
                        continue;
                    }
                    let scale = [1.0, 1.0, 0.5, -1.0, 2.0, 0.25][rng.int(6) as usize - 1];
                    let mask = MASKS[rng.int(5) as usize - 1];
                    r.ops.push(vec![2.0, child as f64, parent as f64, scale, mask as f64]);
                    let ok = tree.link(c, p, scale, Some(mask)).is_ok();
                    if ok {
                        links[child].push(parent);
                    }
                    r.put(if ok { 1.0 } else { -1.0 }, format!("link {} {}", child, parent));
                }
            }
            6 if !l.is_empty() => {
                let child = pick(rng, &l);
                if links[child].is_empty() {
                    continue;
                }
                let parent = links[child][rng.int(links[child].len() as i64) as usize - 1];
                r.ops.push(vec![4.0, child as f64, parent as f64]);
                let ok = tree.unlink(slots[child].unwrap(), slots[parent].unwrap());
                links[child].retain(|&x| x != parent);
                r.put(ok as u8 as f64, format!("unlink {} {}", child, parent));
            }
            7 if !l.is_empty() => {
                let child = pick(rng, &l);
                if links[child].is_empty() {
                    continue;
                }
                let parent = links[child][rng.int(links[child].len() as i64) as usize - 1];
                let scale = [1.0, 0.5, -1.0, 3.0, 0.1][rng.int(5) as usize - 1];
                r.ops.push(vec![5.0, child as f64, parent as f64, scale]);
                let x = match tree.set_scale(slots[child].unwrap(), slots[parent].unwrap(), scale) {
                    Ok(b) => b as u8 as f64,
                    Err(_) => -1.0,
                };
                r.put(x, format!("set_scale {} {}", child, parent));
            }
            8..=11 if !l.is_empty() => {
                let s = pick(rng, &l);
                let src = rng.range(1, 6);
                let mut op = vec![6.0, s as f64, src as f64];
                let mut values: Vec<(String, f64)> = Vec::new();
                let mut used = Vec::new();
                for _ in 0..rng.range(1, 5) {
                    let t = rng.range(1, NTYPES as i64);
                    if used.contains(&t) {
                        continue;
                    }
                    used.push(t);
                    let v = value(rng);
                    op.extend([t as f64, v]);
                    values.push((format!("t{}", t), v));
                }
                r.ops.push(op);
                let vals: Vec<(stellar_graph::modifiers::Ty, f64)> = values.iter().map(|(n, v)| (n.into(), *v)).collect();
                tree.add(slots[s].unwrap(), &format!("s{}", src), &vals);
            }
            12 if !l.is_empty() => {
                let s = pick(rng, &l);
                let src = rng.range(1, 6);
                r.ops.push(vec![7.0, s as f64, src as f64]);
                let ok = tree.remove(slots[s].unwrap(), &format!("s{}", src));
                r.put(ok as u8 as f64, format!("remove {} s{}", s, src));
            }
            13..=17 if !l.is_empty() => {
                for _ in 0..rng.range(1, 4) {
                    let s = pick(rng, &l);
                    let t = rng.range(1, NTYPES as i64);
                    r.ops.push(vec![8.0, s as f64, t as f64]);
                    let x = tree.get(slots[s].unwrap(), (&format!("t{}", t)).into());
                    r.put(x, format!("get {} t{}", s, t));
                }
            }
            18 if !l.is_empty() => {
                let s = pick(rng, &l);
                let t = rng.range(1, NTYPES as i64);
                r.ops.push(vec![10.0, s as f64, t as f64]);
                let x = tree.local_value(slots[s].unwrap(), (&format!("t{}", t)).into());
                r.put(x, format!("local {} t{}", s, t));
            }
            19 if l.len() > 4 && rng.int(3) == 1 => {
                let s = pick(rng, &l);
                r.ops.push(vec![9.0, s as f64]);
                tree.destroy(slots[s].unwrap());
                slots[s] = None;
                links[s].clear();
                for ls in links.iter_mut() {
                    ls.retain(|&x| x != s);
                }
            }
            20 => {
                r.ops.push(vec![11.0]);
                let st = tree.g.stats();
                r.put(tree.nholders() as f64, "nholders".into());
                r.put(tree.nnodes() as f64, "nnodes".into());
                r.put(st.nodes as f64, "graph nodes".into());
                r.put(st.edges as f64, "graph edges".into());
            }
            _ => {}
        }
    }
    // every value of every live holder
    for s in live(&slots) {
        for t in 1..=NTYPES {
            r.ops.push(vec![8.0, s as f64, t as f64]);
            let x = tree.get(slots[s].unwrap(), (&format!("t{}", t)).into());
            r.put(x, format!("final get {} t{}", s, t));
        }
    }
    r.ops.push(vec![11.0]);
    let st = tree.g.stats();
    r.put(tree.nholders() as f64, "nholders".into());
    r.put(tree.nnodes() as f64, "nnodes".into());
    r.put(st.nodes as f64, "graph nodes".into());
    r.put(st.edges as f64, "graph edges".into());
    if let Err(m) = tree.g.check(1e-9) {
        panic!("invariant: {}", m);
    }
    r
}

#[test]
fn random_trees_against_the_lua_tree() {
    let lua = oracle::lua();
    let run: Function = lua.load(DRIVER).eval().unwrap();
    let seed = env("ORACLE_SEED", 1);
    let rounds = env("ORACLE_ROUNDS", 60);
    let mut rng = Rng::new(seed);
    let (mut nops, mut nvalues) = (0usize, 0usize);
    for k in 0..rounds {
        let cats: Vec<i32> = (0..NTYPES).map(|_| CATS[rng.int(CATS.len() as i64) as usize - 1]).collect();
        let r = round(&mut rng, &cats);
        let t: Table = lua.create_table().unwrap();
        for (i, o) in r.ops.iter().enumerate() {
            t.raw_set(i + 1, lua.create_sequence_from(o.iter().copied()).unwrap()).unwrap();
        }
        let lt: Vec<f64> = run.call((cats.clone(), t)).unwrap();
        oracle::same(&format!("round {} (seed {})", k, seed), &r.out, &lt, &r.labels);
        nops += r.ops.len();
        nvalues += r.out.len();
    }
    println!("oracle_tree: {} rounds, {} operations, {} values compared bit for bit", rounds, nops, nvalues);
}

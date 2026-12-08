//! The oracle of the economy formulas: random category trees (parents, add and mult tables,
//! triggered modifiers), units with blocks (some gated by trigger inputs) on planets linked to
//! countries, sources of the generated modifiers, trigger and scale changes and totals, driven
//! through the Lua economy (`stellar.graph.economy` in LuaJIT) and the Rust one, every entry and
//! total read compared bit for bit.
//!
//!   ORACLE_SEED=1 ORACLE_ROUNDS=100 cargo test --release --test oracle_economy

mod common;
mod oracle;

use common::Rng;
use mlua::{Function, Table};
use stellar_graph::core::Graph;
use stellar_graph::economy::{Block, Categories, Category, Economy, Triggered, Unit, UnitSpec, TABLES};
use stellar_graph::modifiers::{Definitions, Tree, Ty};
use stellar_graph::{HolderId, NodeId};

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

const RESOURCES: [&str; 4] = ["energy", "minerals", "food", "alloys"];
const NSLOTS: usize = 9; // 0..2 countries, 3..8 planets

const DRIVER: &str = r#"
local core = require("stellar.graph.core")
local modifiers = require("stellar.graph.modifiers")
local economy = require("stellar.graph.economy")
local TABLES = economy.TABLES
local RES = { "energy", "minerals", "food", "alloys" }
return function(catspec, names, ops)
    local cats = economy.categories()
    for i = 1, #catspec do
        local c = catspec[i]
        local spec = { add = {}, mult = {}, triggered = {} }
        if c[1] > 0 then spec.parent = "c" .. c[1] end
        for t = 1, 4 do
            if math.floor(c[2] / 2 ^ (t - 1)) % 2 == 1 then spec.add[TABLES[t]] = true end
            if math.floor(c[3] / 2 ^ (t - 1)) % 2 == 1 then spec.mult[TABLES[t]] = true end
        end
        for j = 1, c[4] do
            local b = 4 + (j - 1) * 3
            local tr = { table = TABLES[c[b + 1]], key = "k" .. i .. "_" .. j }
            if c[b + 2] == 1 then tr.add = true end
            if c[b + 3] == 1 then tr.mult = true end
            spec.triggered[j] = tr
        end
        cats:add("c" .. i, spec)
    end
    local g = core.new()
    local tree = modifiers.new(g, modifiers.definitions())
    local eco = economy.new(tree, cats, { resources = RES })
    local slots, units, trigs, totals = {}, {}, {}, {}
    local out, n = {}, 0
    local function put(x) n = n + 1; out[n] = x end
    for i = 1, #ops do
        local o = ops[i]
        local k = o[1]
        if k == 1 then
            local s = o[2]
            local h = tree:holder(s < 3 and "country" or "planet", s)
            slots[s] = h
            if o[3] >= 0 then tree:link(h, slots[o[3]], o[4]) end
        elseif k == 2 then
            local spec = { category = "c" .. o[3] }
            for j = 5, #o, 4 do
                local t = TABLES[o[j]]
                spec[t] = spec[t] or {}
                local block = { values = { [RES[o[j + 1]]] = o[j + 2] } }
                if o[j + 3] > 0 then
                    block.trigger = g:input(o[j + 3] - 1)
                    trigs[#trigs + 1] = block.trigger
                end
                spec[t][#spec[t] + 1] = block
            end
            units[#units + 1] = eco:unit(slots[o[2]], spec, o[4])
        elseif k == 3 then
            local values = {}
            for j = 4, #o, 2 do values[names[o[j]]] = o[j + 1] end
            tree:add(slots[o[2]], "s" .. o[3], values)
        elseif k == 4 then
            put(tree:remove(slots[o[2]], "s" .. o[3]) and 1 or 0)
        elseif k == 5 then
            g:set(eco:trigger(slots[o[2]], "c" .. o[3], o[4]), o[5])
        elseif k == 6 then
            eco:set_scale(units[o[2]], o[3])
        elseif k == 7 then
            g:set(trigs[o[2]], o[3])
        elseif k == 8 then
            put(g:get(units[o[2]][TABLES[o[3]]][RES[o[4]]]))
        elseif k == 9 then
            totals[#totals + 1] = eco:total()
        elseif k == 10 then
            g:link(units[o[2]][TABLES[o[3]]][RES[o[4]]], totals[o[5]], o[6])
        elseif k == 11 then
            put(g:get(totals[o[2]]))
        elseif k == 12 then
            g:mark(math.huge)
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

/// random categories: (Lua spec rows, the Rust categories)
fn categories(rng: &mut Rng) -> (Vec<Vec<f64>>, Categories) {
    let n = rng.range(2, 7) as usize;
    let mut rows = Vec::new();
    let mut cats = Categories::new();
    for i in 1..=n {
        let parent = if i > 1 && rng.int(3) != 1 { rng.range(1, i as i64 - 1) } else { 0 };
        let (addm, multm) = (rng.range(0, 15), rng.range(0, 15));
        let ntrig = if rng.int(2) == 1 { rng.range(1, 2) } else { 0 };
        let mut row = vec![parent as f64, addm as f64, multm as f64, ntrig as f64];
        let mut cat = Category { name: format!("c{}", i), ..Default::default() };
        if parent > 0 {
            cat.parent = Some(format!("c{}", parent));
        }
        for (t, name) in TABLES.iter().enumerate() {
            if addm >> t & 1 == 1 {
                cat.add.insert(name.to_string());
            }
            if multm >> t & 1 == 1 {
                cat.mult.insert(name.to_string());
            }
        }
        for j in 1..=ntrig {
            let t = rng.range(1, 4);
            let (a, m) = (rng.range(0, 1), rng.range(0, 1));
            row.extend([t as f64, a as f64, m as f64]);
            cat.triggered.push(Triggered {
                table: TABLES[t as usize - 1].to_string(),
                key: Some(format!("k{}_{}", i, j)),
                add: a == 1,
                mult: m == 1,
                trigger: None,
            });
        }
        rows.push(row);
        cats.add(&format!("c{}", i), cat);
    }
    (rows, cats)
}

fn value(rng: &mut Rng) -> f64 {
    match rng.int(3) {
        1 => rng.range(-20, 20) as f64 * 0.05,
        2 => rng.range(-10, 10) as f64 + rng.float(),
        _ => rng.float() * 2.0 - 1.5,
    }
}

fn round(rng: &mut Rng, rows: &mut Vec<Vec<f64>>, names: &mut Vec<String>) -> Round {
    let (crows, cats) = categories(rng);
    *rows = crows;
    let ncat = rows.len() as i64;
    let res: Vec<String> = RESOURCES.iter().map(|s| s.to_string()).collect();
    names.clear();
    for c in &cats.list {
        names.extend(cats.generated(c, &res));
    }
    names.push("unrelated_mult".into());
    let ntrig: Vec<i64> = rows.iter().map(|r| r[3] as i64).collect();
    let mut eco = Economy::new(cats, res, None);
    let mut tree = Tree::new(Graph::new(), Definitions::new());
    let mut r = Round { ops: Vec::new(), out: Vec::new(), labels: Vec::new() };
    let mut slots: Vec<HolderId> = Vec::new();
    let mut units: Vec<Unit> = Vec::new();
    let mut trigs: Vec<NodeId> = Vec::new();
    let mut totals: Vec<NodeId> = Vec::new();
    for s in 0..NSLOTS {
        let h = tree.holder(if s < 3 { "country" } else { "planet" }, s as u64);
        let (p, scale) = if s >= 3 { (rng.range(0, 2), [1.0, 1.0, 0.5, 2.0][rng.int(4) as usize - 1]) } else { (-1, 1.0) };
        r.ops.push(vec![1.0, s as f64, p as f64, scale]);
        if p >= 0 {
            tree.link(h, slots[p as usize], scale, None).unwrap();
        }
        slots.push(h);
    }
    let steps = rng.range(100, 400);
    for step in 0..steps {
        let what = if step < 6 { 1 } else { rng.int(16) };
        match what {
            1 | 2 => {
                let s = rng.range(0, NSLOTS as i64 - 1) as usize;
                let c = rng.range(1, ncat);
                let scale = rng.range(0, 40) as f64 * 0.05;
                let mut op = vec![2.0, s as f64, c as f64, scale];
                let mut spec = UnitSpec { category: format!("c{}", c), tables: Vec::new() };
                for _ in 0..rng.range(1, 6) {
                    let t = rng.range(1, 4);
                    let re = rng.range(1, 4);
                    let amount = rng.range(-5, 10) as f64 * 0.5;
                    let gate = if rng.int(3) == 1 { rng.range(1, 2) } else { 0 };
                    op.extend([t as f64, re as f64, amount, gate as f64]);
                    let trigger = (gate > 0).then(|| {
                        let n = tree.g.input((gate - 1) as f64);
                        trigs.push(n);
                        n
                    });
                    let tname = TABLES[t as usize - 1];
                    let block = Block { values: vec![(RESOURCES[re as usize - 1].to_string(), amount)], trigger };
                    match spec.tables.iter_mut().find(|(n, _)| n == tname) {
                        Some((_, b)) => b.push(block),
                        None => spec.tables.push((tname.to_string(), vec![block])),
                    }
                }
                r.ops.push(op);
                let u = eco.unit(&mut tree, slots[s], &spec, Some(scale));
                units.push(u);
            }
            3..=5 => {
                let s = rng.range(0, NSLOTS as i64 - 1) as usize;
                let src = rng.range(1, 5);
                let mut op = vec![3.0, s as f64, src as f64];
                let mut values: Vec<(usize, f64)> = Vec::new();
                for _ in 0..rng.range(1, 6) {
                    let ni = rng.int(names.len() as i64) as usize;
                    if values.iter().any(|&(x, _)| x == ni) {
                        continue;
                    }
                    let v = value(rng);
                    op.extend([ni as f64, v]);
                    values.push((ni, v));
                }
                r.ops.push(op);
                let vals: Vec<(Ty, f64)> = values.iter().map(|&(ni, v)| ((&names[ni - 1]).into(), v)).collect();
                tree.add(slots[s], &format!("s{}", src), &vals);
            }
            6 => {
                let s = rng.range(0, NSLOTS as i64 - 1) as usize;
                let src = rng.range(1, 5);
                r.ops.push(vec![4.0, s as f64, src as f64]);
                let ok = tree.remove(slots[s], &format!("s{}", src));
                r.put(ok as u8 as f64, format!("remove {} s{}", s, src));
            }
            7 => {
                let c = rng.range(1, ncat);
                if ntrig[c as usize - 1] == 0 {
                    continue;
                }
                let s = rng.range(0, NSLOTS as i64 - 1) as usize;
                let i = rng.range(1, ntrig[c as usize - 1]);
                let x = rng.range(0, 1) as f64;
                r.ops.push(vec![5.0, s as f64, c as f64, i as f64, x]);
                let n = eco.trigger(&mut tree, slots[s], &format!("c{}", c), i as usize);
                tree.g.set(n, x).unwrap();
            }
            8 if !units.is_empty() => {
                let u = rng.int(units.len() as i64) as usize;
                let x = rng.range(0, 40) as f64 * 0.05 + if rng.int(2) == 1 { rng.float() } else { 0.0 };
                r.ops.push(vec![6.0, u as f64, x]);
                eco.set_scale(&mut tree, &units[u - 1], x);
            }
            9 if !trigs.is_empty() => {
                let t = rng.int(trigs.len() as i64) as usize;
                let x = rng.range(0, 1) as f64;
                r.ops.push(vec![7.0, t as f64, x]);
                tree.g.set(trigs[t - 1], x).unwrap();
            }
            10..=12 if !units.is_empty() => {
                for _ in 0..rng.range(1, 4) {
                    read_entry(rng, &mut r, &mut tree, &units);
                }
            }
            13 if !units.is_empty() => {
                if totals.is_empty() || rng.int(4) == 1 {
                    r.ops.push(vec![9.0]);
                    totals.push(eco.total(&mut tree, None));
                }
                let ti = rng.int(totals.len() as i64) as usize;
                let u = rng.int(units.len() as i64) as usize;
                let (t, list) = &units[u - 1].tables[rng.int(units[u - 1].tables.len() as i64) as usize - 1];
                let (re, n) = &list[rng.int(list.len() as i64) as usize - 1];
                let count = rng.range(1, 5) as f64;
                let tix = TABLES.iter().position(|x| x == t).unwrap() + 1;
                let rix = RESOURCES.iter().position(|x| x == re).unwrap() + 1;
                if tree.g.link(*n, totals[ti - 1], count).is_err() {
                    continue; // already linked
                }
                r.ops.push(vec![10.0, u as f64, tix as f64, rix as f64, ti as f64, count]);
            }
            14 if !totals.is_empty() => {
                let ti = rng.int(totals.len() as i64) as usize;
                r.ops.push(vec![11.0, ti as f64]);
                let x = tree.g.get(totals[ti - 1]);
                r.put(x, format!("total {}", ti));
            }
            15 => {
                r.ops.push(vec![12.0]);
                tree.g.mark(u64::MAX);
            }
            _ => {}
        }
    }
    for u in 1..=units.len() {
        for (t, list) in &units[u - 1].tables {
            for (re, n) in list {
                let tix = TABLES.iter().position(|x| x == t).unwrap() + 1;
                let rix = RESOURCES.iter().position(|x| x == re).unwrap() + 1;
                r.ops.push(vec![8.0, u as f64, tix as f64, rix as f64]);
                let x = tree.g.get(*n);
                r.put(x, format!("final entry {} {} {}", u, t, re));
            }
        }
    }
    for ti in 1..=totals.len() {
        r.ops.push(vec![11.0, ti as f64]);
        let x = tree.g.get(totals[ti - 1]);
        r.put(x, format!("final total {}", ti));
    }
    if let Err(m) = tree.g.check(1e-9) {
        panic!("invariant: {}", m);
    }
    r
}

fn read_entry(rng: &mut Rng, r: &mut Round, tree: &mut Tree, units: &[Unit]) {
    let u = rng.int(units.len() as i64) as usize;
    let (t, list) = &units[u - 1].tables[rng.int(units[u - 1].tables.len() as i64) as usize - 1];
    let (re, n) = &list[rng.int(list.len() as i64) as usize - 1];
    let tix = TABLES.iter().position(|x| x == t).unwrap() + 1;
    let rix = RESOURCES.iter().position(|x| x == re).unwrap() + 1;
    r.ops.push(vec![8.0, u as f64, tix as f64, rix as f64]);
    let x = tree.g.get(*n);
    r.put(x, format!("entry {} {} {}", u, t, re));
}

#[test]
fn random_economies_against_the_lua_economy() {
    let lua = oracle::lua();
    let run: Function = lua.load(DRIVER).eval().unwrap();
    let seed = env("ORACLE_SEED", 1);
    let rounds = env("ORACLE_ROUNDS", 60);
    let mut rng = Rng::new(seed);
    let (mut nops, mut nvalues) = (0usize, 0usize);
    let (mut rows, mut names) = (Vec::new(), Vec::new());
    for k in 0..rounds {
        let r = round(&mut rng, &mut rows, &mut names);
        let seq = |v: &Vec<Vec<f64>>| -> Table {
            let t = lua.create_table().unwrap();
            for (i, o) in v.iter().enumerate() {
                t.raw_set(i + 1, lua.create_sequence_from(o.iter().copied()).unwrap()).unwrap();
            }
            t
        };
        let lt: Vec<f64> = run.call((seq(&rows), names.clone(), seq(&r.ops))).unwrap();
        oracle::same(&format!("round {} (seed {})", k, seed), &r.out, &lt, &r.labels);
        nops += r.ops.len();
        nvalues += r.out.len();
    }
    println!("oracle_economy: {} rounds, {} operations, {} values compared bit for bit", rounds, nops, nvalues);
}

//! The oracle of the scheduler: a fake clock that moves a fixed step at every read (and jumps
//! between frames), random graphs of every class, input changes, frames, tick barriers, speed and
//! date changes and plans, driven through the Lua scheduler (`stellar.graph.schedule` in LuaJIT)
//! and the Rust one. Every frame's work, time and finished flag, every barrier's work, every plan,
//! the pending counts after each tick, the statistics, the cost estimate and every node's value
//! are compared bit for bit: the clock reads happen at the same points, or the times would differ.
//!
//!   ORACLE_SEED=1 ORACLE_ROUNDS=100 cargo test --release --test oracle_schedule

mod common;
mod oracle;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use common::Rng;
use mlua::{Function, Table};
use stellar_graph::core::{Graph, Op};
use stellar_graph::schedule::{Options, Scheduler};
use stellar_graph::NodeId;

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

const DRIVER: &str = r#"
local core = require("stellar.graph.core")
local schedule = require("stellar.graph.schedule")
return function(opts, nodes, ops)
    local g = core.new()
    local now, step = 0, opts[6]
    local function clock() now = now + step; return now end
    local s = schedule.new(g, {
        fps = opts[1], budget = opts[2], tick = opts[3] >= 0 and opts[3] or nil, chunk = opts[4],
        mark_chunk = opts[5], clock = clock, measure = opts[7] == 1,
    })
    local ids = {}
    for i = 1, #nodes do
        local d = nodes[i]
        local id = g:add(d[1], d[2], d[3])
        ids[i] = id
        for j = 4, #d, 2 do g:link(ids[d[j]], id, d[j + 1]) end
    end
    local out, n = {}, 0
    local function put(x) n = n + 1; out[n] = x end
    for i = 1, #ops do
        local o = ops[i]
        local k = o[1]
        if k == 1 then
            g:set(ids[o[2]], o[3])
        elseif k == 2 then
            now = now + o[2]
            local r = s:frame()
            put(r.work); put(r.time); put(r.finished and 1 or 0); put(s.cost); put(s.fps)
        elseif k == 3 then
            put(s:before_tick())
            local p = s:after_tick()
            put(p.frontier); put(p.total)
            for c = 1, 5 do put(p.dirty[c]) end
            put(s.tick_in_day); put(s.day_in_month); put(s.tick_seconds or -1)
        elseif k == 4 then
            s:set_speed(o[2] >= 0 and o[2] or nil)
        elseif k == 5 then
            s:set_date(o[2], o[3])
        elseif k == 6 then
            local p = s:plan()
            for c = 1, 4 do put(p[c].pending); put(p[c].frames); put(p[c].quota) end
            put(p.cost); put(p.frame_budget_nodes)
        elseif k == 7 then
            now = now + o[2]
        end
    end
    local st = s.stats
    put(st.frames); put(st.ticks); put(st.frame_time); put(st.frame_work); put(st.over_budget)
    put(st.unmarked_frames); put(st.barrier_work); put(st.barrier_time); put(st.mark_time)
    for c = 1, 5 do put(st.done[c]) end
    for i = 1, #ids do put(g:get(ids[i])) end
    g:free()
    return out
end
"#;

struct Round {
    opts: Vec<f64>,
    nodes: Vec<Vec<f64>>,
    ops: Vec<Vec<f64>>,
    out: Vec<f64>,
    labels: Vec<String>,
}

impl Round {
    fn put(&mut self, x: f64, l: &str) {
        self.out.push(x);
        self.labels.push(l.to_string());
    }
}

fn round(rng: &mut Rng) -> Round {
    let fps = [60.0, 30.0, 144.0][rng.int(3) as usize - 1];
    let budget = [0.002, 0.0005, 0.01][rng.int(3) as usize - 1];
    let tick = [0.1, 0.5, 2.0, -1.0][rng.int(4) as usize - 1];
    let chunk = [64, 4, 1, 17][rng.int(4) as usize - 1] as u64;
    let mark_chunk = [4096, 8, 64][rng.int(3) as usize - 1] as u64;
    let step = [1e-5, 3e-6, 1e-4][rng.int(3) as usize - 1];
    let measure = rng.int(2) == 1;
    let opts = vec![fps, budget, tick, chunk as f64, mark_chunk as f64, step, measure as u8 as f64];
    let now = Arc::new(AtomicU64::new(0f64.to_bits()));
    let clock_now = now.clone();
    let mut s = Scheduler::new(Options {
        fps,
        budget,
        tick: (tick >= 0.0).then_some(tick),
        chunk,
        mark_chunk,
        clock: Some(Box::new(move || {
            let t = f64::from_bits(clock_now.load(Ordering::Relaxed)) + step;
            clock_now.store(t.to_bits(), Ordering::Relaxed);
            t
        })),
        measure,
    });
    let advance = |dt: f64| {
        let t = f64::from_bits(now.load(Ordering::Relaxed)) + dt;
        now.store(t.to_bits(), Ordering::Relaxed);
    };
    let mut g = Graph::new();
    let mut r = Round { opts, nodes: Vec::new(), ops: Vec::new(), out: Vec::new(), labels: Vec::new() };
    let mut ids: Vec<NodeId> = Vec::new();
    let mut inputs: Vec<usize> = Vec::new();
    let size = rng.range(30, 400) as usize;
    for i in 0..size {
        let c = rng.range(1, 5) as u8;
        let (o, b) = if i < 8 || rng.int(4) == 1 {
            (Op::Input, rng.range(-50, 50) as f64 * 0.5)
        } else {
            [(Op::Sum, 0.25), (Op::Sum, -1.0), (Op::Max, -1e9), (Op::Product, 1.0)][rng.int(4) as usize - 1]
        };
        let id = g.add(o, Some(b), c);
        let mut d = vec![o as u8 as f64, b, c as f64];
        if o == Op::Input {
            inputs.push(i);
        } else {
            let nin = if o == Op::Product { rng.range(1, 2) } else { rng.range(1, 5) };
            let mut seen = Vec::new();
            for _ in 0..nin {
                // from the last 40 nodes: long chains
                let lo = i.saturating_sub(40) as i64;
                let u = rng.range(lo, i as i64 - 1) as usize;
                if seen.contains(&u) {
                    continue;
                }
                seen.push(u);
                let coef = [1.0, 0.5, -1.0, 1.0][rng.int(4) as usize - 1];
                g.link(ids[u], id, coef).unwrap();
                d.extend([(u + 1) as f64, coef]);
            }
        }
        ids.push(id);
        r.nodes.push(d);
    }
    let frame_gap = 1.0 / fps;
    for _ in 0..rng.range(100, 500) {
        match rng.int(12) {
            1..=4 => {
                for _ in 0..rng.range(1, 30) {
                    let i = inputs[rng.int(inputs.len() as i64) as usize - 1];
                    let x = rng.range(-100, 100) as f64 * 0.25;
                    r.ops.push(vec![1.0, (i + 1) as f64, x]);
                    g.set(ids[i], x).unwrap();
                }
            }
            5..=8 => {
                let gap = frame_gap * (0.5 + rng.float());
                r.ops.push(vec![2.0, gap]);
                advance(gap);
                let f = s.frame(&mut g);
                r.put(f.work as f64, "frame work");
                r.put(f.time, "frame time");
                r.put(f.finished as u8 as f64, "frame finished");
                r.put(s.cost, "cost");
                r.put(s.fps, "fps");
            }
            9 | 10 => {
                r.ops.push(vec![3.0]);
                let w = s.before_tick(&mut g);
                r.put(w as f64, "barrier work");
                let p = s.after_tick(&mut g);
                r.put(p.frontier as f64, "pending frontier");
                r.put(p.total as f64, "pending total");
                for c in 0..5 {
                    r.put(p.dirty[c] as f64, "pending dirty");
                }
                r.put(s.tick_in_day as f64, "tick_in_day");
                r.put(s.day_in_month as f64, "day_in_month");
                r.put(s.tick_seconds.unwrap_or(-1.0), "tick_seconds");
            }
            11 => match rng.int(4) {
                1 => {
                    let t = [0.1, 0.5, 2.0, -1.0][rng.int(4) as usize - 1];
                    r.ops.push(vec![4.0, t]);
                    s.set_speed((t >= 0.0).then_some(t));
                }
                2 => {
                    let (d, t) = (rng.range(0, 29), rng.range(0, 9));
                    r.ops.push(vec![5.0, d as f64, t as f64]);
                    s.set_date(d as u32, t as u32);
                }
                _ => {
                    let dt = rng.float() * 0.3;
                    r.ops.push(vec![7.0, dt]);
                    advance(dt);
                }
            },
            _ => {
                r.ops.push(vec![6.0]);
                let p = s.plan(&g, None);
                for c in 0..4 {
                    r.put(p.shares[c].pending as f64, "plan pending");
                    r.put(p.shares[c].frames, "plan frames");
                    r.put(p.shares[c].quota as f64, "plan quota");
                }
                r.put(p.cost, "plan cost");
                r.put(p.frame_budget_nodes, "plan frame_budget_nodes");
            }
        }
    }
    let st = s.stats.clone();
    for (v, l) in [
        (st.frames as f64, "frames"),
        (st.ticks as f64, "ticks"),
        (st.frame_time, "frame_time"),
        (st.frame_work as f64, "frame_work"),
        (st.over_budget as f64, "over_budget"),
        (st.unmarked_frames as f64, "unmarked_frames"),
        (st.barrier_work as f64, "barrier_work"),
        (st.barrier_time, "barrier_time"),
        (st.mark_time, "mark_time"),
    ] {
        r.put(v, l);
    }
    for c in 0..5 {
        r.put(st.done[c] as f64, "done");
    }
    for &id in &ids {
        let x = g.get(id);
        r.put(x, "final value");
    }
    r
}

#[test]
fn random_schedules_against_the_lua_scheduler() {
    let lua = oracle::lua();
    let run: Function = lua.load(DRIVER).eval().unwrap();
    let seed = env("ORACLE_SEED", 1);
    let rounds = env("ORACLE_ROUNDS", 60);
    let mut rng = Rng::new(seed);
    let (mut nops, mut nvalues) = (0usize, 0usize);
    for k in 0..rounds {
        let r = round(&mut rng);
        let seq = |v: &Vec<Vec<f64>>| -> Table {
            let t = lua.create_table().unwrap();
            for (i, o) in v.iter().enumerate() {
                t.raw_set(i + 1, lua.create_sequence_from(o.iter().copied()).unwrap()).unwrap();
            }
            t
        };
        let lt: Vec<f64> = run.call((r.opts.clone(), seq(&r.nodes), seq(&r.ops))).unwrap();
        oracle::same(&format!("round {} (seed {})", k, seed), &r.out, &lt, &r.labels);
        nops += r.ops.len();
        nvalues += r.out.len();
    }
    println!("oracle_schedule: {} rounds, {} operations, {} values compared bit for bit", rounds, nops, nvalues);
}

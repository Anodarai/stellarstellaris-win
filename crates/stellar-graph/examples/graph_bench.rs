//! graph_bench: `tools/graph_bench.lua` in Rust, and the Lua bench itself in LuaJIT (through mlua)
//! with the same parameters and the same random numbers, side by side: a synthetic late game of
//! countries, fleets, ships and planets with modifiers, read the way tooltips and the simulation
//! read them.
//!
//!   cargo_msvc.cmd run --release --example graph_bench -j 1 -- [ships] [types] [ticks] [--rust-only]
//!
//! Defaults: 10000 ships (1000 fleets, 50 countries, 2000 planets), 20 modifier types read per
//! ship, 200 simulated ticks. Both benches draw from a Park-Miller generator (seed 7; the Lua's
//! math.random is replaced by the same), so both build the same world, and the work counters they
//! print (dirty nodes, computes, deltas, cutoffs) must agree. The simulated session runs on the
//! real clock, so its counters may differ.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use stellar_graph::core::{Graph, Options, FRAME, MONTH, TICK};
use stellar_graph::modifiers::{Definitions, Tree, CATEGORY};
use stellar_graph::schedule::{self, Scheduler};
use stellar_graph::{HolderId, NodeId, TypeId};

/// Park-Miller (16807, 2^31 - 1): exact in doubles, so the Lua can draw the same numbers
struct Rng(f64);

impl Rng {
    /// a..=b, as math.random(a, b)
    fn range(&mut self, a: i64, b: i64) -> i64 {
        self.0 = (self.0 * 16807.0) % 2147483647.0;
        a + (self.0 % (b - a + 1) as f64) as i64
    }
}

fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// (name, ms, note) of every phase
type Phases = Vec<(String, f64, String)>;

fn phase<R: Into<Option<String>>>(phases: &mut Phases, name: &str, f: impl FnOnce() -> R) -> f64 {
    let t0 = now();
    let r = f().into();
    let dt = now() - t0;
    let note = r.unwrap_or_default();
    println!("{:<58} {:>9.3} ms{}", name, dt * 1000.0, if note.is_empty() { String::new() } else { format!("  {}", note) });
    phases.push((name.to_string(), dt * 1000.0, note));
    dt
}

fn mask(name: &str) -> i32 {
    CATEGORY.iter().find(|(n, _)| *n == name).map(|&(_, b)| b).unwrap()
}

fn rust_bench(nships: usize, nread: usize, nticks: usize) -> (Phases, Vec<String>) {
    let mut phases = Phases::new();
    let mut notes = Vec::new();
    let nfleets = (nships / 10).max(1);
    let ncountries = 50;
    let nplanets = 2000;
    let ntypes = 400;
    let ship_types = 120;
    let mut rng = Rng(7.0);

    let mut defs = Definitions::new();
    let (ships_m, countries_m, planets_m) = (mask("Ships"), mask("Countries"), mask("Planets"));
    let tnames: Vec<String> = (1..=ntypes).map(|i| format!("type_{}", i)).collect();
    for i in 1..=ntypes {
        defs.add(&tnames[i - 1], Some(if i <= ship_types { ships_m } else if i % 2 == 0 { countries_m } else { planets_m }));
    }
    let mut tree = Tree::new(Graph::with_options(Options { nodes: 4096, edges: 16384, epsilon: 0.0 }), defs);

    // a Lua table { [type] = value }: a later draw of a type replaces the value
    let random_values = |rng: &mut Rng, k: usize, from: i64, to: i64| -> Vec<(TypeId, f64)> {
        let mut v: Vec<(TypeId, f64)> = Vec::with_capacity(k);
        for _ in 0..k {
            let t = rng.range(from, to) as TypeId;
            let x = rng.range(1, 20) as f64 / 100.0;
            match v.iter_mut().find(|(u, _)| *u == t) {
                Some(e) => e.1 = x,
                None => v.push((t, x)),
            }
        }
        v
    };

    let mut countries: Vec<HolderId> = Vec::new();
    let mut fleets: Vec<HolderId> = Vec::new();
    let mut ships: Vec<HolderId> = Vec::new();
    let mut planets: Vec<HolderId> = Vec::new();
    let mut fleet_of: Vec<usize> = Vec::new();
    let mut country_of_fleet: Vec<usize> = Vec::new();
    let sources: Vec<String> = (1..=40).map(|s| format!("source{}", s)).collect();
    let components: Vec<String> = (1..=3).map(|s| format!("component{}", s)).collect();

    phase(
        &mut phases,
        &format!("build {} countries, {} fleets, {} ships, {} planets", ncountries, nfleets, nships, nplanets),
        || {
            for c in 1..=ncountries {
                let h = tree.holder("country", c as u64);
                countries.push(h);
                for s in 0..40 {
                    let v = random_values(&mut rng, 4, 1, ntypes as i64);
                    tree.add_ids(h, &sources[s], &v);
                }
            }
            for f in 1..=nfleets {
                let h = tree.holder("fleet", f as u64);
                fleets.push(h);
                let c = (f - 1) % ncountries;
                country_of_fleet.push(c);
                tree.link(h, countries[c], 1.0, None).unwrap();
                let v = random_values(&mut rng, 3, 1, ship_types as i64);
                tree.add_ids(h, "leader", &v);
            }
            for s in 1..=nships {
                let h = tree.holder("ship", s as u64);
                ships.push(h);
                let f = (s - 1) % nfleets;
                fleet_of.push(f);
                tree.link(h, fleets[f], 1.0, Some(ships_m as i64)).unwrap();
                for k in 0..3 {
                    let v = random_values(&mut rng, 5, 1, ship_types as i64);
                    tree.add_ids(h, &components[k], &v);
                }
            }
            for p in 1..=nplanets {
                let h = tree.holder("planet", p as u64);
                planets.push(h);
                tree.link(h, countries[(p - 1) % ncountries], 1.0, Some(planets_m as i64)).unwrap();
                let v = random_values(&mut rng, 10, ship_types as i64 + 1, ntypes as i64);
                tree.add_ids(h, "buildings", &v);
            }
            None::<String>
        },
    );

    // the types each ship's tooltip reads
    let reads: Vec<TypeId> = (1..=nread).map(|i| tree.defs.find(&tnames[(i * 7) % ship_types]).unwrap()).collect();

    phase(&mut phases, &format!("materialize {} types on every ship (first read)", nread), || {
        let mut t = 0.0;
        for &h in &ships {
            for &r in &reads {
                t += tree.get(h, r.into());
            }
        }
        std::hint::black_box(t);
        let st = tree.g.stats();
        Some(format!("{} nodes, {} edges, {:.1} MB arrays", st.nodes, st.edges, st.bytes as f64 / (1 << 20) as f64))
    });

    let ship_nodes: Vec<Vec<NodeId>> =
        ships.iter().map(|&h| reads.iter().map(|&r| tree.node(h, r.into())).collect()).collect();
    let read_all = |g: &mut Graph| -> f64 {
        let mut t = 0.0;
        for ns in &ship_nodes {
            for &n in ns {
                t += g.get(n);
            }
        }
        t
    };

    let nreads = nships * nread;
    let dt = phase(&mut phases, &format!("tooltip reads, all clean ({} reads)", nreads), || {
        std::hint::black_box(read_all(&mut tree.g));
        None::<String>
    });
    println!("    {:.1} ns per clean read", dt / nreads as f64 * 1e9);

    // one country-level change (an edict on one type)
    let c1 = countries[0];
    let before = tree.g.stats();
    phase(&mut phases, "country edict on 1 type: add (O(1))", || {
        tree.add_ids(c1, "edict_test", &[(reads[0], 0.25)]);
        None::<String>
    });
    phase(&mut phases, "  mark (end of tick)", || {
        tree.g.mark(1_000_000_000_000_000_000);
        Some(format!("{} dirty", tree.g.pending().total))
    });
    phase(&mut phases, "  read every ship's tooltip again (pulls what changed)", || {
        std::hint::black_box(read_all(&mut tree.g));
        None::<String>
    });
    let after = tree.g.stats();
    let line = format!("computes {}, cutoffs {}", after.computes - before.computes, after.cutoffs - before.cutoffs);
    println!("    {}", line);
    notes.push(line);

    // the same change, the game's way: every modifier below it rebuilt whole
    phase(&mut phases, "baseline: the game's rebuild for the same change (Lua tables)", || {
        let (mut entries, mut objects) = (0usize, 1usize);
        let ch = tree.get_holder(c1).unwrap();
        let mut cmap: HashMap<TypeId, f64> = HashMap::new();
        for (t, v) in ch.values() {
            cmap.insert(t, v);
            entries += 1;
        }
        for f in 0..nfleets {
            if country_of_fleet[f] == 0 {
                let fl = tree.get_holder(fleets[f]).unwrap();
                let mut fmap: HashMap<TypeId, f64> = HashMap::new();
                for (&t, &v) in &cmap {
                    fmap.insert(t, v);
                    entries += 1;
                }
                for (t, v) in fl.values() {
                    *fmap.entry(t).or_insert(0.0) += v;
                    entries += 1;
                }
                objects += 1;
                for (&child, _) in fl.children.iter() {
                    let chh = tree.get_holder(child).unwrap();
                    let mut smap: HashMap<TypeId, f64> = HashMap::new();
                    for (&t, &v) in &fmap {
                        if tree.defs.cats(t) & ships_m != 0 {
                            smap.insert(t, v);
                            entries += 1;
                        }
                    }
                    for (t, v) in chh.values() {
                        *smap.entry(t).or_insert(0.0) += v;
                        entries += 1;
                    }
                    std::hint::black_box(&smap);
                    objects += 1;
                }
            }
        }
        Some(format!("{} modifiers rebuilt, {} entries added", objects, entries))
    });

    // many changes at once: every country changes 5 types
    let before = tree.g.stats();
    phase(&mut phases, "every country changes 5 types (sets)", || {
        for &c in &countries {
            let v = random_values(&mut rng, 5, 1, ntypes as i64);
            tree.add_ids(c, "edict_wide", &v);
        }
        None::<String>
    });
    phase(&mut phases, "  mark", || {
        tree.g.mark(1_000_000_000_000_000_000);
        Some(format!("{} dirty", tree.g.pending().total))
    });
    phase(&mut phases, "  flush everything", || {
        tree.g.flush(stellar_graph::READ);
        None::<String>
    });
    let after = tree.g.stats();
    let line = format!(
        "computes {}, deltas {}, fulls {}, cutoffs {}, changes {}",
        after.computes - before.computes,
        after.deltas - before.deltas,
        after.fulls - before.fulls,
        after.cutoffs - before.cutoffs,
        after.changes - before.changes
    );
    println!("    {}", line);
    notes.push(line);

    // ship churn: components change on 10% of the ships
    phase(&mut phases, &format!("{} ships change a component", nships / 10), || {
        for s in (0..nships).step_by(10) {
            let v = random_values(&mut rng, 5, 1, ship_types as i64);
            tree.add_ids(ships[s], "component1", &v);
        }
        tree.g.flush(stellar_graph::READ);
        None::<String>
    });

    // fleet moves: 1% of the ships change fleet
    phase(&mut phases, &format!("{} ships change fleet (relink {} types each)", nships / 100, nread), || {
        for s in (0..nships).step_by(100) {
            let f = fleet_of[s];
            let f2 = (f + 1) % nfleets;
            tree.unlink(ships[s], fleets[f]);
            tree.link(ships[s], fleets[f2], 1.0, Some(ships_m as i64)).unwrap();
            fleet_of[s] = f2;
        }
        tree.g.flush(stellar_graph::READ);
        None::<String>
    });

    let line = format!("invariants: {}", match tree.g.check(1e-6) {
        Ok(()) => "ok".to_string(),
        Err(m) => format!("FAILED: {}", m),
    });
    println!("{}", line);
    notes.push(line);
    {
        let mut bad = 0;
        for s in (0..nships).step_by(97) {
            let (h, f) = (ships[s], fleets[fleet_of[s]]);
            let c = countries[country_of_fleet[fleet_of[s]]];
            for &t in &reads {
                let val = |x: HolderId| tree.get_holder(x).unwrap().value(t);
                let want = val(h) + val(f) + val(c);
                if (tree.get(h, t.into()) - want).abs() > 1e-9 {
                    bad += 1;
                }
            }
        }
        let line = format!("spot check of ship values: {}", if bad == 0 { "ok".to_string() } else { format!("{} wrong", bad) });
        println!("{}", line);
        notes.push(line);
    }

    // a simulated session: ticks at a game speed, frames at 60 fps, a 2 ms budget per frame
    {
        let fake = Arc::new(AtomicU64::new(0f64.to_bits()));
        let fk = fake.clone();
        let mut s = Scheduler::new(schedule::Options {
            fps: 60.0,
            budget: 0.002,
            tick: Some(0.1),
            clock: Some(Box::new(move || f64::from_bits(fk.load(Ordering::Relaxed)) + now())),
            ..Default::default()
        });
        for sh in 0..nships {
            if country_of_fleet[fleet_of[sh]] == 0 {
                tree.g.set_class(ship_nodes[sh][0], TICK).unwrap();
            }
        }
        for f in 0..nfleets {
            let n = tree.node(fleets[f], reads[1].into());
            tree.g.set_class(n, MONTH).unwrap();
        }
        let mut tooltip: Vec<NodeId> = Vec::new();
        for sh in 0..nships.min(200) {
            for i in 0..nread {
                tooltip.push(ship_nodes[sh][i]);
                tree.g.set_class(ship_nodes[sh][i], FRAME).unwrap();
            }
        }
        let (mut frames, mut max_frame, mut total_frame) = (0usize, 0f64, 0f64);
        let frames_per_tick = 6;
        let t0 = now();
        for _ in 0..nticks {
            s.before_tick(&mut tree.g);
            for _ in 0..3 {
                let c = rng.range(1, ncountries as i64) as usize - 1;
                let v = random_values(&mut rng, 5, 1, ntypes as i64);
                tree.add_ids(countries[c], "edict_wide", &v);
            }
            for _ in 0..20 {
                let sh = rng.range(1, nships as i64) as usize - 1;
                let v = random_values(&mut rng, 5, 1, ship_types as i64);
                tree.add_ids(ships[sh], "component2", &v);
            }
            s.after_tick(&mut tree.g);
            for _ in 0..frames_per_tick {
                let a = now();
                s.frame(&mut tree.g);
                for &n in &tooltip {
                    std::hint::black_box(tree.g.get(n));
                }
                let ft = now() - a;
                frames += 1;
                total_frame += ft;
                max_frame = max_frame.max(ft);
                let f = f64::from_bits(fake.load(Ordering::Relaxed)) + 1.0 / 60.0;
                fake.store(f.to_bits(), Ordering::Relaxed);
            }
        }
        let st = &s.stats;
        let session = now() - t0;
        println!(
            "simulated {} ticks, {} frames in {:.2} s: graph work per frame avg {:.3} ms, max {:.3} ms",
            nticks,
            frames,
            session,
            total_frame / frames as f64 * 1000.0,
            max_frame * 1000.0
        );
        let done: Vec<String> = st.done.iter().map(|d| d.to_string()).collect();
        println!(
            "    barrier (missed) work {} nodes in {:.3} ms total, frames over budget {}, done by class {}",
            st.barrier_work,
            st.barrier_time * 1000.0,
            st.over_budget,
            done.join("/")
        );
        phases.push((format!("session: {} ticks, {} frames (whole)", nticks, frames), session * 1000.0, String::new()));
        phases.push(("session: graph work per frame, avg".into(), total_frame / frames as f64 * 1000.0, String::new()));
        phases.push(("session: graph work per frame, max".into(), max_frame * 1000.0, String::new()));
        let line = format!("invariants after the session: {}", match tree.g.check(1e-6) {
            Ok(()) => "ok".to_string(),
            Err(m) => format!("FAILED: {}", m),
        });
        println!("{}", line);
        notes.push(line);
    }
    (phases, notes)
}

/// the Lua bench in LuaJIT, its output captured: -> (phases, other lines)
fn lua_bench(nships: usize, nread: usize, nticks: usize) -> (Phases, Vec<String>) {
    use mlua::Lua;
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap();
    let path = repo.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path).to_string();
    let lua = unsafe { Lua::unsafe_new() };
    let lines = Arc::new(Mutex::new(String::new()));
    let sink = lines.clone();
    let write = lua
        .create_function(move |_, args: mlua::Variadic<mlua::String>| {
            let mut s = sink.lock().unwrap();
            for a in args.iter() {
                let t = a.to_str().unwrap().to_string();
                print!("{}", t);
                s.push_str(&t);
            }
            std::io::stdout().flush().ok();
            Ok(())
        })
        .unwrap();
    lua.globals().get::<mlua::Table>("io").unwrap().set("write", write).unwrap();
    lua.load(format!(
        r#"
package.path = "{p}/lua/?.lua;" .. package.path
arg = {{ [0] = "{p}/tools/graph_bench.lua", "{s}", "{r}", "{t}" }}
local x = 7
math.randomseed = function() end
math.random = function(a, b)
    x = (x * 16807) % 2147483647
    if b == nil then a, b = 1, a end
    return a + x % (b - a + 1)
end
"#,
        p = path,
        s = nships,
        r = nread,
        t = nticks
    ))
    .exec()
    .unwrap();
    let jit: String = lua.load("return tostring(jit and jit.version) .. ', JIT ' .. tostring(jit and jit.status())").eval().unwrap();
    println!("{}", jit);
    let src = std::fs::read_to_string(repo.join("tools").join("graph_bench.lua")).unwrap();
    lua.load(&src).set_name("@tools/graph_bench.lua").exec().unwrap();
    let text = lines.lock().unwrap().clone();
    let mut phases = Phases::new();
    let mut notes = Vec::new();
    let mut session = None;
    for line in text.lines() {
        // "%-58s %9.3f ms[  note]" (a longer name pushes the time right)
        let phase_line = !line.starts_with("    ") && !line.starts_with("simulated ") && line.contains(" ms");
        if phase_line {
            let i = line.find(" ms").unwrap();
            let head = line[..i].trim_end();
            let cut = head.rfind(' ').unwrap();
            let ms: f64 = head[cut + 1..].parse().unwrap();
            let note = line[i + 3..].trim().to_string();
            phases.push((head[..cut].trim_end().to_string(), ms, note));
        } else if let Some(rest) = line.strip_prefix("simulated ") {
            // "simulated N ticks, F frames in S s: graph work per frame avg A ms, max M ms"
            let w: Vec<&str> = rest.split_whitespace().collect();
            let (ticks, frames, secs) = (w[0], w[2], w[5].parse::<f64>().unwrap());
            let avg: f64 = w[12].parse().unwrap();
            let max: f64 = w[15].parse().unwrap();
            session = Some((format!("session: {} ticks, {} frames (whole)", ticks, frames), secs * 1000.0, avg, max));
        } else {
            notes.push(line.trim().to_string());
        }
    }
    if let Some((name, whole, avg, max)) = session {
        phases.push((name, whole, String::new()));
        phases.push(("session: graph work per frame, avg".into(), avg, String::new()));
        phases.push(("session: graph work per frame, max".into(), max, String::new()));
    }
    (phases, notes)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rust_only = args.iter().any(|a| a == "--rust-only");
    let nums: Vec<usize> = args.iter().filter_map(|a| a.parse().ok()).collect();
    let nships = nums.first().copied().unwrap_or(10000);
    let nread = nums.get(1).copied().unwrap_or(20);
    let nticks = nums.get(2).copied().unwrap_or(200);
    assert!(nships <= 200000, "graph_bench: at most 200000 ships");

    println!("== Rust ==");
    let (rp, rn) = rust_bench(nships, nread, nticks);
    if rust_only {
        return;
    }
    println!("\n== LuaJIT (tools/graph_bench.lua through mlua) ==");
    let (lp, ln) = lua_bench(nships, nread, nticks);

    println!("\n== side by side ({} ships, {} types read, {} ticks) ==", nships, nread, nticks);
    println!("| phase | LuaJIT ms | Rust ms | LuaJIT / Rust |");
    println!("|---|---:|---:|---:|");
    for (name, rms, _) in &rp {
        match lp.iter().find(|(n, _, _)| n.trim_end() == name.trim_end()) {
            Some((_, lms, _)) => println!("| {} | {:.3} | {:.3} | {:.1}x |", name.trim(), lms, rms, lms / rms.max(1e-6)),
            None => println!("| {} | (not found) | {:.3} | |", name.trim(), rms),
        }
    }
    // the deterministic phases' counters must agree
    let mut agree = true;
    for (name, _, rnote) in &rp {
        if let Some((_, _, lnote)) = lp.iter().find(|(n, _, _)| n.trim_end() == name.trim_end()) {
            let strip = |s: &str| {
                s.split(", ").filter(|p| !p.contains("MB") && p.parse::<f64>().is_err()).collect::<Vec<_>>().join(", ")
            };
            if !name.starts_with("session") && strip(rnote) != strip(lnote) {
                println!("DIFFERENT: {}: rust '{}', lua '{}'", name.trim(), rnote, lnote);
                agree = false;
            }
        }
    }
    for n in &rn {
        if n.starts_with("computes") && !ln.contains(n) {
            println!("DIFFERENT counters: rust '{}' not in the Lua's output", n);
            agree = false;
        }
    }
    println!("counters of the deterministic phases: {}", if agree { "identical" } else { "DIFFERENT" });
}

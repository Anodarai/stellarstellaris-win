//! The parity gate of the Rust port (docs/rust_port.md section 5): the same save run for the same
//! days twice, once all in Lua and once with the named Rust parts, and the two compared.
//!
//!   sim\cargo_msvc.cmd run --release --example parity -- <save.sav> <days> [--rust <names>]
//!       [--base <names>] [--out <dir>] [--no-daily] [--golden <dir>]
//!
//! Each run is its own process (this program with `--one`), so nothing is shared between them but
//! the inputs. The runs use the store world (`STELLAR_WORLD=store`), no worker pool
//! (`STELLAR_WORKERS=0`: a pool's countries are taken in the order threads get there) and
//! `STELLAR_RUST=<names>` (`none` for the Lua run; `--base` gives the first run's, to compare two
//! Rust sets). What is compared, cheapest to localize first:
//!
//! - the random draw count, after each day and at the end;
//! - the world after each day (`engine.world.write()`, the store written as text: a 64-bit hash
//!   per day), so the first day that differs is known (`--no-daily` skips the per-day writes);
//! - the phase errors (their text);
//! - the gamestate written at the end (`engine.save`: the save's layout, head and all), byte for
//!   byte.
//!
//! On a difference it reruns both sides to the first day that differs, writes both worlds there
//! (`<out>/a_day<N>.txt`, `<out>/b_day<N>.txt`) and prints the first differing line with its path
//! of keys (`country.0.modules.standard_economy_module.resources.energy`).
//!
//! `--golden <dir>` keeps side a's record (`a.days`, `a.errors`, `a.time`, `a.gamestate` and
//! `a.meta`, which names the save, the days, the daily setting and the base) in `<dir>`: the first
//! run records it, later runs with the same save, days and settings reuse it instead of running side
//! a. This is the gate for a part whose Lua is deleted: record the golden while the Lua is still
//! there (with `--base none`), and keep it. A golden side cannot be rerun to the first differing
//! day, so a difference is then localized by the day only (rerun without `--golden`, from a commit
//! that still has the Lua, to see the line).
//!
//! The run's own settings go through the environment as usual (STELLARIS_DIR, STELLAR_STORE_SCALE,
//! ...); STELLAR_WORLD, STELLAR_WORKERS and STELLAR_RUST are set here. Exit code 0: identical.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use stellar_sim::{save, Runtime, Simulation};

/// What one run gives the comparison: per day (the draw count, the world's hash), the phase errors,
/// the end's gamestate and the time the days took.
struct Record {
    days: Vec<(u32, u64)>,
    errors: Vec<String>,
    seconds: f64,
}

fn hash(text: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// `--one <save> <days> <out_prefix> <daily 0|1> [<stop_day>]`: one side's run, in this process.
/// Writes `<prefix>.days` (one line a day: `day draws hash`), `<prefix>.errors`, `<prefix>.gamestate`
/// (or `<prefix>.world` with only the store's text, when stopping early) and `<prefix>.time`.
fn one(save_path: &str, days: u64, prefix: &str, daily: bool, stop: Option<u64>) -> Result<(), String> {
    let game_dir = save::game_dir().ok_or("no Stellaris install: set STELLARIS_DIR")?;
    let gamestate = save::read_gamestate(save_path).map_err(|e| format!("read the save: {e}"))?;
    let date = save::date_of(&gamestate).ok_or("the save's date")?;
    let tick = save::tick_of(&gamestate).unwrap_or(0);
    let (seed, position) = save::random_of(&gamestate).unwrap_or((0, 0));
    let runtime = Runtime::new(date, seed).map_err(|e| format!("the Lua runtime: {e}"))?;
    runtime.rng.borrow_mut().position = position;
    let loaded = runtime.load(&game_dir, Some(&gamestate), None).map_err(|e| format!("load: {e}"))?;
    drop(gamestate);
    eprintln!("{prefix}: {}", loaded.lines().next().unwrap_or(""));
    let mut sim = Simulation::new(runtime);
    sim.set_tick_count(tick);
    let write_world = |sim: &Simulation| -> Result<String, String> {
        sim.runtime.eval::<String>("return require('engine.world').write()").map_err(|e| format!("world.write: {e}"))
    };
    let mut lines = String::new();
    let mut seconds = 0.0;
    let last = stop.unwrap_or(days);
    for day in 1..=last {
        let t = Instant::now();
        sim.run_days(1);
        seconds += t.elapsed().as_secs_f64();
        let draws = sim.runtime.rng.borrow().position.wrapping_sub(position);
        let h = if daily || Some(day) == stop { hash(write_world(&sim)?.as_bytes()) } else { 0 };
        lines.push_str(&format!("{day} {draws} {h:016x}\n"));
    }
    std::fs::write(format!("{prefix}.days"), lines).map_err(|e| e.to_string())?;
    std::fs::write(format!("{prefix}.errors"), sim.errors.join("\n---\n")).map_err(|e| e.to_string())?;
    std::fs::write(format!("{prefix}.time"), format!("{seconds}")).map_err(|e| e.to_string())?;
    if stop.is_some() {
        std::fs::write(format!("{prefix}.world"), write_world(&sim)?).map_err(|e| e.to_string())?;
    } else {
        let (text, _) = sim.runtime.save_text_at(sim.tick_count()).map_err(|e| format!("save: {e}"))?;
        std::fs::write(format!("{prefix}.gamestate"), text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Runs this program with `--one` for one side, with its STELLAR_RUST.
fn spawn(rust: &str, save_path: &str, days: u64, prefix: &Path, daily: bool, stop: Option<u64>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut c = Command::new(exe);
    c.arg("--one").arg(save_path).arg(days.to_string()).arg(prefix).arg(if daily { "1" } else { "0" });
    if let Some(s) = stop {
        c.arg(s.to_string());
    }
    c.env("STELLAR_WORLD", "store").env("STELLAR_WORKERS", "0").env("STELLAR_RUST", rust);
    // (Windows' default of a quarter fills the index region on a 2200 save's load)
    if std::env::var_os("STELLAR_STORE_SCALE").is_none() {
        c.env("STELLAR_STORE_SCALE", "1");
    }
    let status = c.status().map_err(|e| format!("spawn: {e}"))?;
    if !status.success() {
        return Err(format!("the run with STELLAR_RUST={rust} failed ({status})"));
    }
    Ok(())
}

fn read_record(prefix: &Path) -> Result<Record, String> {
    let p = |ext: &str| PathBuf::from(format!("{}.{ext}", prefix.display()));
    let days = std::fs::read_to_string(p("days"))
        .map_err(|e| e.to_string())?
        .lines()
        .filter_map(|l| {
            let mut it = l.split(' ');
            let _day = it.next()?;
            let draws = it.next()?.parse().ok()?;
            let h = u64::from_str_radix(it.next()?, 16).ok()?;
            Some((draws, h))
        })
        .collect();
    let errors = std::fs::read_to_string(p("errors")).map_err(|e| e.to_string())?;
    let errors = if errors.is_empty() { Vec::new() } else { errors.split("\n---\n").map(str::to_string).collect() };
    let seconds = std::fs::read_to_string(p("time")).map_err(|e| e.to_string())?.trim().parse().unwrap_or(0.0);
    Ok(Record { days, errors, seconds })
}

/// The first line where a and b differ (1-based), the two lines, and the path of keys to it in a:
/// each `key = {` opens a level, each `}` closes one.
fn first_difference(a: &str, b: &str) -> Option<(usize, String, String, String)> {
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let n = la.len().max(lb.len());
    let mut path: Vec<String> = Vec::new();
    // (the save's layout writes `key=` and the `{` on the next line)
    let mut pending: Option<String> = None;
    for i in 0..n {
        let (x, y) = (la.get(i).copied().unwrap_or("<end>"), lb.get(i).copied().unwrap_or("<end>"));
        if x != y {
            let key = x.trim().split([' ', '=']).next().unwrap_or("").to_string();
            let mut p = path.clone();
            if !key.is_empty() && key != "}" {
                p.push(key);
            }
            return Some((i + 1, x.to_string(), y.to_string(), p.join(".")));
        }
        let t = x.trim();
        if t == "{" {
            path.push(pending.take().unwrap_or_else(|| "[]".to_string()));
        } else if t.ends_with('{') {
            pending = None;
            path.push(t.split([' ', '=']).next().filter(|k| !k.is_empty() && *k != "{").unwrap_or("[]").to_string());
        } else if t.ends_with('=') {
            pending = Some(t.trim_end_matches('=').trim().to_string());
        } else {
            pending = None;
            if t == "}" {
                path.pop();
            }
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--one") {
        let days: u64 = args[3].parse().expect("days");
        let stop = args.get(6).and_then(|s| s.parse().ok());
        if let Err(e) = one(&args[2], days, &args[4], args[5] == "1", stop) {
            eprintln!("{e}");
            std::process::exit(2);
        }
        return;
    }
    let save_path = args.get(1).expect("usage: parity <save.sav> <days> [--rust <names>] [--base <names>] [--out <dir>] [--no-daily]").clone();
    let days: u64 = args.get(2).and_then(|s| s.parse().ok()).expect("days");
    let mut rust = "all".to_string();
    let mut base = "none".to_string();
    let mut out = std::env::temp_dir().join("stellar_parity");
    let mut daily = true;
    let mut golden: Option<PathBuf> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--rust" => {
                rust = args[i + 1].clone();
                i += 1;
            }
            "--base" => {
                base = args[i + 1].clone();
                i += 1;
            }
            "--out" => {
                out = PathBuf::from(&args[i + 1]);
                i += 1;
            }
            "--no-daily" => daily = false,
            "--golden" => {
                golden = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            a => panic!("unknown argument {a}"),
        }
        i += 1;
    }
    std::fs::create_dir_all(&out).expect("the output folder");
    let pb = out.join("b");
    // side a: run here, or the golden record (reused when it matches, else recorded there)
    let meta = format!("save {save_path}\ndays {days}\ndaily {daily}\nbase {base}\n");
    let reuse = golden.as_ref().is_some_and(|g| std::fs::read_to_string(g.join("a.meta")).ok().as_deref() == Some(meta.as_str()));
    let pa = match &golden {
        Some(g) => {
            std::fs::create_dir_all(g).expect("the golden folder");
            g.join("a")
        }
        None => out.join("a"),
    };
    println!("parity: {save_path}, {days} days; a: STELLAR_RUST={base}{}, b: STELLAR_RUST={rust}; files in {}",
        match (&golden, reuse) {
            (Some(g), true) => format!(" (golden, reused from {})", g.display()),
            (Some(g), false) => format!(" (recorded as the golden in {})", g.display()),
            _ => String::new(),
        },
        out.display());
    let t = Instant::now();
    // the two sides run at once: separate processes, each single-threaded (no worker pool)
    let (ra, rb) = std::thread::scope(|s| {
        let ja = s.spawn(|| if reuse { Ok(()) } else { spawn(&base, &save_path, days, &pa, daily, None) });
        let jb = s.spawn(|| spawn(&rust, &save_path, days, &pb, daily, None));
        (ja.join().unwrap(), jb.join().unwrap())
    });
    if let (Some(g), false, Ok(())) = (&golden, reuse, &ra) {
        std::fs::write(g.join("a.meta"), &meta).expect("the golden's meta");
    }
    if let Err(e) = ra.and(rb) {
        println!("FAILED: {e}");
        std::process::exit(2);
    }
    let (a, b) = (read_record(&pa).expect("a's record"), read_record(&pb).expect("b's record"));
    println!("runs: {:.1} s wall; days: a {:.2} s, b {:.2} s ({:.1} / {:.1} ms a day)", t.elapsed().as_secs_f64(), a.seconds, b.seconds,
        a.seconds * 1000.0 / days as f64, b.seconds * 1000.0 / days as f64);

    let mut same = true;
    let draws = (a.days.last().map(|d| d.0), b.days.last().map(|d| d.0));
    println!("draws: a {:?}, b {:?}{}", draws.0.unwrap_or(0), draws.1.unwrap_or(0), if draws.0 == draws.1 { "" } else { "  DIFFER" });
    same &= draws.0 == draws.1;
    let first_day = a.days.iter().zip(&b.days).position(|(x, y)| x != y).map(|d| d as u64 + 1);
    match first_day {
        None => println!("days: {} days, every day's draws{} equal", a.days.len(), if daily { " and world" } else { "" }),
        Some(d) => {
            let (x, y) = (a.days[d as usize - 1], b.days[d as usize - 1]);
            println!("days: first difference on day {d}: draws {} / {}, world {:016x} / {:016x}", x.0, y.0, x.1, y.1);
            same = false;
        }
    }
    if a.errors != b.errors {
        println!("errors: a {}, b {}  DIFFER", a.errors.len(), b.errors.len());
        for e in b.errors.iter().filter(|e| !a.errors.contains(e)).take(3) {
            println!("  only in b: {}", e.lines().next().unwrap_or(""));
        }
        same = false;
    } else {
        println!("errors: {} in each, the same", a.errors.len());
    }
    let ga = std::fs::read(format!("{}.gamestate", pa.display())).expect("a.gamestate");
    let gb = std::fs::read(out.join("b.gamestate")).expect("b.gamestate");
    if ga == gb {
        println!("gamestate: identical, {} bytes", ga.len());
    } else {
        same = false;
        println!("gamestate: DIFFERS ({} / {} bytes)", ga.len(), gb.len());
        let (ta, tb) = (String::from_utf8_lossy(&ga), String::from_utf8_lossy(&gb));
        if let Some((line, x, y, path)) = first_difference(&ta, &tb) {
            println!("  line {line}, at {path}:\n  a: {x}\n  b: {y}");
        }
    }
    // the first differing day, localized: both sides again to that day, their worlds compared
    if let (Some(d), true) = (first_day.filter(|_| daily), golden.is_some()) {
        println!("day {d}: side a is a golden record, not rerun (rerun without --golden from a commit with the Lua to see the line)");
    } else if let Some(d) = first_day.filter(|_| daily) {
        let (sa, sb) = (out.join(format!("a_day{d}")), out.join(format!("b_day{d}")));
        let r = std::thread::scope(|s| {
            let ja = s.spawn(|| spawn(&base, &save_path, days, &sa, false, Some(d)));
            let jb = s.spawn(|| spawn(&rust, &save_path, days, &sb, false, Some(d)));
            ja.join().unwrap().and(jb.join().unwrap())
        });
        match r {
            Err(e) => println!("day {d}: rerun failed: {e}"),
            Ok(()) => {
                let ta = std::fs::read_to_string(format!("{}.world", sa.display())).unwrap_or_default();
                let tb = std::fs::read_to_string(format!("{}.world", sb.display())).unwrap_or_default();
                match first_difference(&ta, &tb) {
                    Some((line, x, y, path)) => println!("day {d}: the world differs first at line {line}, {path}:\n  a: {x}\n  b: {y}"),
                    None => println!("day {d}: the worlds written again are the same (the difference is in the draws, or not reproducible)"),
                }
            }
        }
    }
    println!("{}", if same { "PARITY: identical" } else { "PARITY: DIFFERENT" });
    std::process::exit(if same { 0 } else { 1 });
}

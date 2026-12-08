//! What the init thread starts, in order (was the body of `lua/init.lua`). Each piece of the port
//! (DESIGN.md section 4) adds its start here, in the place `init.lua` gave it: the lexer first
//! (before the game reads its first script file), the turn tick last.

use crate::resolve::{self, Image};
use crate::{game, heartbeat, log, settings};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub fn start() {
    // one analysis of the game for everything below (kept in cache\ next to the DLL, by md5)
    let t0 = Instant::now();
    let cache = settings::dir().map(|d| d.join("cache"));
    let mut image = match Image::this_module(cache) {
        Ok(i) => i,
        Err(e) => {
            log!("cannot analyse the game: {e}");
            return;
        }
    };
    log!("{} analysed in {:.1}s, {} functions, md5 {}", image.path, t0.elapsed().as_secs_f64(), image.count(), image.md5());
    let t1 = Instant::now();
    let found = resolve::functions(&mut image);
    log!(
        "resolve: {} of {} functions found in {} rounds ({:.2}s)",
        found.found_count(),
        found.entries.len(),
        found.rounds,
        t1.elapsed().as_secs_f64()
    );
    for e in found.entries.iter().filter(|e| e.found.is_none()) {
        log!("resolve: {} not found: {}", e.name, e.error.as_deref().unwrap_or("?"));
    }

    // D2..D10 start here, in init.lua's order (lexer, token table, modifier index, load screen,
    // databases, ...)

    // the turn tick reaches us: log the first ticks, then each new month, with how long the tick
    // that started it took (the tick that runs MonthlyUpdate) and the ticks of the month
    log_ticks();
    // last: from here on the game's main thread calls into us
    if let Err(e) = game::start(&image, &found) {
        log!("game: cannot hook the turn tick: {e}");
    }

    let mut first = true;
    heartbeat::register("core", move |_| {
        if first {
            first = false;
            log!("heartbeat");
        }
    });
}

struct TickLog {
    ticks: u64,
    month_ticks: u64,
    started: Option<Instant>,
}

fn log_ticks() {
    let state = Arc::new(Mutex::new(TickLog { ticks: 0, month_ticks: 0, started: None }));
    let s = state.clone();
    game::on_before_tick("tick log", move |_| {
        s.lock().unwrap().started = Some(Instant::now());
    });
    let s = state.clone();
    game::on_after_tick("tick log", move |t| {
        let mut s = s.lock().unwrap();
        s.ticks += 1;
        s.month_ticks += 1;
        if s.ticks <= 3 {
            let ms = s.started.map_or(0.0, |i| i.elapsed().as_secs_f64() * 1000.0);
            log!(
                "tick {} ({}) in {:.1} ms; CGameState {:#x} ({} g_CurrentGameState), database {:#x}, thread {}",
                s.ticks,
                t.date_string(),
                ms,
                t.gamestate,
                if game::current() == Some(t.gamestate) { "=" } else { "NOT" },
                t.db,
                crate::process::thread_id()
            );
        }
    });
    let s = state;
    game::on_after_day("tick log", move |t| {
        let (_, _, day) = t.date();
        if day == 1 {
            let mut s = s.lock().unwrap();
            let ms = s.started.map_or(0.0, |i| i.elapsed().as_secs_f64() * 1000.0);
            log!(
                "new month {}: its first tick took {:.1} ms, {} ticks since the last one (skipped by us: {})",
                t.date_string(),
                ms,
                s.month_ticks,
                game::skipped_ticks()
            );
            s.month_ticks = 0;
        }
    });
}

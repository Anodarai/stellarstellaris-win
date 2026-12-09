//! The game state, and a hook in the main loop where our code can use it (was
//! `lua/stellar/game.lua` and the turn tick of src/dll/lua.cpp; see docs/main_loop.md).
//!
//! CGameState::HandleTurnTick runs one tick of the game, on the main thread, inside
//! CSession::ProcessSynchronousCommands: where the game itself changes the game state, at the same
//! point on every multiplayer client. A day is 10 ticks: every tick runs MicroUpdate and the AI,
//! and the tick that starts a new day also moves the date and runs DailyUpdate, MonthlyUpdate and
//! YearlyUpdate. Once `start` has hooked it, callbacks run around the ticks, with
//! g_AllowGlobalGameStateAccess open:
//!
//! ```ignore
//! game::on_before_tick("x", |t| ...);  // before every tick
//! game::on_after_tick("x", |t| ...);   // after every tick
//! game::on_after_day("x", |t| ...);    // after the tick that started a new day: its daily,
//!                                      // monthly and yearly updates are done
//! ```
//!
//! `Tick` holds the CGameState and its CGameStateDatabase (addresses) and the date. The callbacks
//! run on the game's main thread; the game never waits for them to be free: while another thread
//! holds the callback list (one being added), the tick goes on without them, and
//! `skipped_ticks()` counts it. In multiplayer, what they change stays in sync only if it is
//! deterministic. A callback that panics is logged and removed.

use crate::memory::Memory;
use crate::pattern::{Pattern, Region};
use crate::resolve::{Image, Resolved};

/// CGameState, from the 4.5.2 PDB. `current_date` (`CGameDate _CurrentDate`: int hours) is at
/// the same offset in 4.5.x and 4.6.x (H:\dev\stellaris\re\ai.md, its date locator); `db`
/// (`CGameStateDatabase *_pDB`) is the 4.5.2 offset, not checked in other builds yet.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub db: u64,
    pub current_date: u64,
}

pub const LAYOUT: Layout = Layout { db: 0x930, current_date: 0xc0 };

/// The functions the turn tick needs (functions.tsv).
pub const FUNCTIONS: [&str; 3] = ["CGameState::HandleTurnTick", "CGameApplication::Update", "CInGameIdler::CheckTick"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Where {
    pub handle_turn_tick: u64,
    pub update: u64,
    pub check_tick: u64,
    /// g_AllowGlobalGameStateAccess
    pub gate: u64,
    pub allow_get_player: u64,
    pub current_game_state: u64,
    /// whether CGameApplication::Update named the same globals (4.5.x: it opens the gate itself;
    /// 4.6.x: it no longer does, CheckTick alone names them)
    pub update_agrees: bool,
}

/// The stores `mov byte ptr [rip+x], value` in `code` (address, global) whose global the same
/// function saved before (`movzx r32, byte ptr [rip+x]`): the game's scoped guards do that, plain
/// stores do not.
fn guarded_stores(code: &Region, memory: &dyn Memory, value: u8) -> Result<Vec<(u64, u64)>, String> {
    let store = Pattern::parse(&format!("c6 05 ?? ?? ?? ?? {value:02x}"))?;
    let save = Pattern::parse("0f b6 [00...101] ?? ?? ?? ??")?;
    let saved: Vec<(u64, u64)> = code.find(&save).into_iter().filter_map(|at| Some((at, memory.relative(at + 3, at + 7)?))).collect();
    let mut out = Vec::new();
    for at in code.find(&store) {
        let Some(target) = memory.relative(at + 2, at + 7) else { continue };
        if saved.iter().any(|&(s, t)| t == target && s < at) {
            out.push((at, target));
        }
    }
    Ok(out)
}

/// Finds the functions and the globals (`game.locate`). `found` is `resolve::functions(image)`;
/// `memory` reads the game's code (the process, or the exe file offline).
///
/// CInGameIdler::CheckTick, which queues the tick commands, opens the game state the same way in
/// every build from 4.5.2 to 4.6.1: it saves g_AllowGlobalGameStateAccess and sets it to 1 (its
/// only guarded store of 1), then saves g_AllowGetPlayer and sets it to 0 (the next guarded store) (`movzx`, then `mov byte ptr [rip+x], imm8`), and it
/// begins by loading g_CurrentGameState (`mov r64, [rip+x]`, read again further on). Up to 4.5.4,
/// CGameApplication::Update opened them too (the Lua's anchor): where it still does, it must name
/// the same globals.
pub fn locate(image: &Image, found: &Resolved, memory: &dyn Memory) -> Result<Where, String> {
    let mut regions = Vec::new();
    for name in FUNCTIONS {
        let f = found.get(name).ok_or_else(|| format!("fnmatch: {name} not found"))?;
        let (start, end) = image.function(f.functions[0]);
        regions.push((start, end));
    }
    let (update, check_tick) = (regions[1], regions[2]);
    let check_code = Region::read(memory, check_tick.0, check_tick.1)?;

    let opened = guarded_stores(&check_code, memory, 1)?;
    let (gate_at, gate) = match opened[..] {
        [g] => g,
        _ => return Err(format!("CInGameIdler::CheckTick: {} guarded stores of 1, expected 1 (the gate)", opened.len())),
    };
    // the first guarded store of 0 after it, within a few instructions (0x24 bytes on)
    let allow_get_player = guarded_stores(&check_code, memory, 0)?
        .into_iter()
        .filter(|&(at, g)| at > gate_at && at < gate_at + 0x80 && g != gate)
        .min()
        .map(|(_, g)| g)
        .ok_or("CInGameIdler::CheckTick: no guarded store of 0 after the gate's (g_AllowGetPlayer)")?;
    // g_CurrentGameState: the first `mov r64, [rip+x]`, whose global CheckTick reads again
    let load = Pattern::parse("[01001.00] 8b [00...101] ?? ?? ?? ??")?;
    let loads: Vec<u64> = check_code.find(&load).into_iter().filter_map(|at| memory.relative(at + 3, at + 7)).collect();
    let current_game_state = *loads.first().ok_or("CInGameIdler::CheckTick: no load of g_CurrentGameState")?;
    if loads.iter().filter(|&&t| t == current_game_state).count() < 2 {
        return Err("CInGameIdler::CheckTick: its first global is read only once (not g_CurrentGameState?)".into());
    }

    // the Lua's anchor, where it is still there: CGameApplication::Update sets g_AllowGetPlayer = 0
    // then the gate = 1 (two `mov byte ptr [rip+x], imm8`), and soon after compares
    // g_CurrentGameState with 0 (`cmp qword ptr [rip+x], reg`: REX.W 39 /r, mod 00, rm 101)
    let update_code = Region::read(memory, update.0, update.1)?;
    let p_gate = Pattern::parse("c6 05 ?? ?? ?? ?? 00 c6 05 ?? ?? ?? ?? 01")?;
    let p_compare = Pattern::parse("[01001.00] 39 [00...101] ?? ?? ?? ??")?;
    let mut update_agrees = false;
    if let [at] = update_code.find(&p_gate)[..] {
        let first = update_code.find(&p_compare).into_iter().filter(|&c| c >= at + 14).min();
        let names = (
            memory.relative(at + 9, at + 14),
            memory.relative(at + 2, at + 7),
            first.and_then(|c| memory.relative(c + 3, c + 7)),
        );
        if names != (Some(gate), Some(allow_get_player), Some(current_game_state)) {
            return Err(format!(
                "CGameApplication::Update and CInGameIdler::CheckTick name other globals: {names:x?} vs {:x?}",
                (gate, allow_get_player, current_game_state)
            ));
        }
        update_agrees = true;
    }
    Ok(Where { handle_turn_tick: regions[0].0, update: update.0, check_tick: check_tick.0, gate, allow_get_player, current_game_state, update_agrees })
}

/// The date of a game date in hours: (year, month, day). The date counts hours from 5000 years
/// (of 365 days) before year 0; Stellaris counts 360-day years of twelve 30-day months
/// (CStellarisDate::GetYear).
pub fn date(hours: i32) -> (i64, i64, i64) {
    let days = (hours as i64 - 43_800_000).div_euclid(24);
    (days.div_euclid(360), days.rem_euclid(360) / 30 + 1, days.rem_euclid(30) + 1)
}

pub fn date_string(hours: i32) -> String {
    let (y, m, d) = date(hours);
    format!("{y}.{m:02}.{d:02}")
}

/// What the callbacks get.
#[derive(Debug, Clone, Copy)]
pub struct Tick {
    /// the CGameState
    pub gamestate: usize,
    /// its CGameStateDatabase (read at `LAYOUT.db`)
    pub db: usize,
    /// the date, in hours
    pub hours: i32,
}

impl Tick {
    pub fn date(&self) -> (i64, i64, i64) {
        date(self.hours)
    }

    pub fn date_string(&self) -> String {
        date_string(self.hours)
    }
}

#[cfg(windows)]
pub use runtime::*;

#[cfg(windows)]
mod runtime {
    use super::*;
    use crate::log;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock, TryLockError};

    pub type Callback = Box<dyn FnMut(&Tick) + Send>;

    struct Callbacks {
        before: Vec<(String, Callback)>,
        after: Vec<(String, Callback)>,
        day: Vec<(String, Callback)>,
        date_before: i32,
    }

    static CALLBACKS: Mutex<Callbacks> = Mutex::new(Callbacks { before: Vec::new(), after: Vec::new(), day: Vec::new(), date_before: 0 });
    /// CGameState::HandleTurnTick's original code (the trampoline)
    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    static GATE: AtomicUsize = AtomicUsize::new(0);
    static SKIPPED: AtomicU64 = AtomicU64::new(0);
    static REPORTED_CLOSED: AtomicBool = AtomicBool::new(false);
    static WHERE: OnceLock<Where> = OnceLock::new();

    fn add(which: fn(&mut Callbacks) -> &mut Vec<(String, Callback)>, name: &str, f: Callback) {
        let mut c = CALLBACKS.lock().unwrap_or_else(|e| e.into_inner());
        which(&mut c).push((name.to_string(), f));
    }

    pub fn on_before_tick(name: &str, f: impl FnMut(&Tick) + Send + 'static) {
        add(|c| &mut c.before, name, Box::new(f));
    }

    pub fn on_after_tick(name: &str, f: impl FnMut(&Tick) + Send + 'static) {
        add(|c| &mut c.after, name, Box::new(f));
    }

    pub fn on_after_day(name: &str, f: impl FnMut(&Tick) + Send + 'static) {
        add(|c| &mut c.day, name, Box::new(f));
    }

    /// How many ticks (before or after) ran without the callbacks because the list was busy.
    pub fn skipped_ticks() -> u64 {
        SKIPPED.load(Ordering::Relaxed)
    }

    /// Where the turn tick was hooked, once `start` succeeded.
    pub fn hooked() -> Option<&'static Where> {
        WHERE.get()
    }

    /// The CGameState (g_CurrentGameState), or None. Outside the turn tick, reading it races the
    /// main thread.
    pub fn current() -> Option<usize> {
        let w = WHERE.get()?;
        // SAFETY: a global of the game, located in its code
        let p = unsafe { std::ptr::read_volatile(w.current_game_state as *const usize) };
        (p != 0).then_some(p)
    }

    fn call_all(list: &mut Vec<(String, Callback)>, what: &str, tick: &Tick) {
        let mut i = 0;
        while i < list.len() {
            let f = &mut list[i].1;
            if catch_unwind(AssertUnwindSafe(|| f(tick))).is_ok() {
                i += 1;
            } else {
                let (name, _) = list.remove(i);
                log!("game: {what} callback {name} failed and is removed (its panic is above)");
            }
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Phase {
        Before,
        After,
    }

    fn turn_tick(phase: Phase, gamestate: usize) {
        let mut callbacks = match CALLBACKS.try_lock() {
            Ok(c) => c,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                SKIPPED.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        let gate = GATE.load(Ordering::Relaxed) as *mut u8;
        // SAFETY: the gate is a global of the game; the game state is the live CGameState the
        // game passed to HandleTurnTick
        unsafe {
            let open = std::ptr::read_volatile(gate);
            std::ptr::write_volatile(gate, 1);
            let tick = Tick {
                gamestate,
                db: std::ptr::read_unaligned((gamestate as u64 + LAYOUT.db) as *const usize),
                hours: std::ptr::read_unaligned((gamestate as u64 + LAYOUT.current_date) as *const i32),
            };
            if open == 0 && !REPORTED_CLOSED.swap(true, Ordering::Relaxed) {
                let when = if phase == Phase::Before { "before" } else { "after" };
                log!("game: the gate was closed {when} a tick ({}): the hook opened it", tick.date_string());
            }
            let c = &mut *callbacks;
            match phase {
                Phase::Before => {
                    c.date_before = tick.hours;
                    call_all(&mut c.before, "before-tick", &tick);
                }
                Phase::After => {
                    call_all(&mut c.after, "after-tick", &tick);
                    if tick.hours != c.date_before {
                        call_all(&mut c.day, "after-day", &tick);
                    }
                }
            }
            std::ptr::write_volatile(gate, open);
        }
    }

    /// void CGameState::HandleTurnTick(CGameState *this, const CPdxArray<uint64_t, int> &checksums)
    type HandleTurnTick = unsafe extern "C" fn(*mut c_void, *const c_void);

    unsafe extern "C" fn turn_tick_hook(gamestate: *mut c_void, checksums: *const c_void) {
        // a panic must not unwind into the game
        let _ = catch_unwind(|| turn_tick(Phase::Before, gamestate as usize));
        let original: HandleTurnTick = std::mem::transmute(ORIGINAL.load(Ordering::SeqCst));
        original(gamestate, checksums);
        let _ = catch_unwind(|| turn_tick(Phase::After, gamestate as usize));
    }

    /// Locates the functions and globals and hooks the turn tick (`game.start`). In the game only.
    pub fn start(image: &Image, found: &Resolved) -> Result<&'static Where, String> {
        if let Some(w) = WHERE.get() {
            return Ok(w);
        }
        let t0 = std::time::Instant::now();
        let memory = crate::memory::Process;
        let w = locate(image, found, &memory)?;
        log!(
            "game: CGameState::HandleTurnTick {:#x}, CGameApplication::Update {:#x}, CInGameIdler::CheckTick {:#x} ({:.2}s)",
            w.handle_turn_tick,
            w.update,
            w.check_tick,
            t0.elapsed().as_secs_f64()
        );
        log!(
            "game: g_AllowGlobalGameStateAccess {:#x}, g_AllowGetPlayer {:#x}, g_CurrentGameState {:#x} (from CheckTick; {})",
            w.gate,
            w.allow_get_player,
            w.current_game_state,
            if w.update_agrees { "CGameApplication::Update names the same" } else { "CGameApplication::Update no longer opens the gate" }
        );
        if memory.u8(w.gate).is_none() {
            return Err(format!("cannot read the gate at {:#x}", w.gate));
        }
        GATE.store(w.gate as usize, Ordering::SeqCst);
        // SAFETY: HandleTurnTick located by its signatures; the hook has its signature
        unsafe { crate::code_hook::install(w.handle_turn_tick as usize, turn_tick_hook as *const () as usize, &ORIGINAL) }.map_err(|e| e.to_string())?;
        let _ = WHERE.set(w);
        log!("game: turn tick hooked");
        Ok(WHERE.get().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        // 2200.01.01: 2200 years of 360 days after the epoch
        let h = (43_800_000 + 2200 * 360 * 24) as i32;
        assert_eq!(date(h), (2200, 1, 1));
        assert_eq!(date_string(h + 24 * 31), "2200.02.02");
        assert_eq!(date_string(h + 24 * 359 + 23), "2200.12.30");
    }
}

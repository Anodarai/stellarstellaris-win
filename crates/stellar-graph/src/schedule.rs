//! Spreads a graph's pending work over frames, by deadline (`graph/schedule.lua`).
//!
//! The game draws frames (about 60 a second) and runs ticks (10 per game day, a tick every 0.1 to
//! 2 seconds depending on the speed, none while paused). A graph ([`crate::core`]) collects the
//! invalidations of a tick; this scheduler computes them in the frames before they are due:
//!
//! * FRAME nodes (what the UI shows) are computed every frame, all of them.
//! * TICK nodes are due before the next tick, DAY nodes before the tick that ends the day, MONTH
//!   nodes before the tick that ends the month. Each frame does its share of each: the pending
//!   count over the frames left before the deadline, given the expected frame rate and tick rate
//!   (whatever the budget: what is due cannot wait, it can only be spread).
//! * Time left in the frame's budget works ahead (the most urgent first); READ nodes are only
//!   computed when read.
//! * [`Scheduler::before_tick`] is the barrier: what is due at this tick and not done yet is done
//!   there (counted as missed: the expected schedule was wrong, or the work came too late to spread).
//! * [`Scheduler::after_tick`] is the end of the tick: it finishes marking, so the graph holds the
//!   complete list of pending invalidations, and advances the date.
//!
//! Work is counted in nodes; the scheduler checks the clock between chunks of nodes, and keeps a
//! running estimate of the cost of a node. The scheduler borrows the graph per call, so the graph's
//! owner keeps it.

use crate::core::{Class, Graph, Pending, DAY, FRAME, MONTH, NCLASS, READ, TICK};

pub const TICKS_PER_DAY: u32 = 10;
pub const DAYS_PER_MONTH: u32 = 30;

/// A clock in seconds
pub type Clock = Box<dyn FnMut() -> f64 + Send + Sync>;

/// The default clock: seconds since the first call in this process
pub fn default_clock() -> Clock {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    Box::new(move || start.elapsed().as_secs_f64())
}

/// Options of a new scheduler
pub struct Options {
    /// expected frames per second
    pub fps: f64,
    /// seconds of graph work per frame
    pub budget: f64,
    /// seconds per tick at the current speed; None while paused
    pub tick: Option<f64>,
    /// nodes between clock checks
    pub chunk: u64,
    /// marking work between clock checks
    pub mark_chunk: u64,
    /// None: [`default_clock`]
    pub clock: Option<Clock>,
    /// follow the measured frame and tick rates
    pub measure: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { fps: 60.0, budget: 0.002, tick: None, chunk: 64, mark_chunk: 4096, clock: None, measure: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScheduleStats {
    pub frames: u64,
    pub ticks: u64,
    pub frame_time: f64,
    pub frame_work: u64,
    pub over_budget: u64,
    pub unmarked_frames: u64,
    pub barrier_work: u64,
    pub barrier_time: f64,
    pub mark_time: f64,
    /// nodes done by class, `done[c - 1]`
    pub done: [u64; NCLASS],
}

/// One class's share in a plan
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Share {
    pub pending: i64,
    /// frames left before the deadline (infinite: never)
    pub frames: f64,
    pub quota: u64,
}

/// What the next frame would do ([`Scheduler::plan`])
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// FRAME..=MONTH, `shares[c - 1]`
    pub shares: [Share; 4],
    pub cost: f64,
    pub frame_budget_nodes: f64,
}

/// One frame's result
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameResult {
    pub work: u64,
    pub time: f64,
    pub finished: bool,
}

pub struct Scheduler {
    pub fps: f64,
    pub budget: f64,
    pub tick_seconds: Option<f64>,
    pub chunk: u64,
    pub mark_chunk: u64,
    clock: Clock,
    pub measure: bool,
    /// ticks done in the current day
    pub tick_in_day: u32,
    /// days done in the current month
    pub day_in_month: u32,
    pub last_tick: Option<f64>,
    pub last_frame: Option<f64>,
    /// estimated seconds per computed node
    pub cost: f64,
    pub stats: ScheduleStats,
}

fn ceil_div(pend: i64, frames: f64) -> u64 {
    (pend as f64 / frames).ceil().max(0.0) as u64
}

impl Scheduler {
    pub fn new(o: Options) -> Scheduler {
        Scheduler {
            fps: o.fps,
            budget: o.budget,
            tick_seconds: o.tick,
            chunk: o.chunk,
            mark_chunk: o.mark_chunk,
            clock: o.clock.unwrap_or_else(default_clock),
            measure: o.measure,
            tick_in_day: 0,
            day_in_month: 0,
            last_tick: None,
            last_frame: None,
            cost: 2e-7,
            stats: ScheduleStats::default(),
        }
    }

    pub fn now(&mut self) -> f64 {
        (self.clock)()
    }

    /// seconds per tick; None when paused
    pub fn set_speed(&mut self, seconds_per_tick: Option<f64>) {
        self.tick_seconds = seconds_per_tick;
    }

    /// where the game is in its month and day
    pub fn set_date(&mut self, day_in_month: u32, tick_in_day: u32) {
        self.day_in_month = day_in_month;
        self.tick_in_day = tick_in_day;
    }

    /// frames left before the deadline of class c (at least 1; infinite if never)
    pub fn frames_until(&mut self, c: Class, now: Option<f64>) -> f64 {
        if c == FRAME {
            return 1.0;
        }
        let ts = match self.tick_seconds {
            Some(ts) if c != READ && ts > 0.0 => ts,
            _ => return f64::INFINITY,
        };
        let now = match now {
            Some(t) => t,
            None => self.now(),
        };
        let to_tick = match self.last_tick {
            Some(lt) => (lt + ts - now).max(0.0),
            None => ts,
        };
        let mut ticks = 0.0; // ticks after the next one
        if c == DAY || c == MONTH {
            ticks = TICKS_PER_DAY as f64 - self.tick_in_day as f64 - 1.0;
            if c == MONTH {
                ticks += (DAYS_PER_MONTH as f64 - self.day_in_month as f64 - 1.0) * TICKS_PER_DAY as f64;
            }
        }
        ((to_tick + ticks * ts) * self.fps).floor().max(1.0)
    }

    /// what a frame would do now
    pub fn plan(&mut self, g: &Graph, now: Option<f64>) -> Plan {
        let now = match now {
            Some(t) => t,
            None => self.now(),
        };
        let mut shares = [Share { pending: 0, frames: 0.0, quota: 0 }; 4];
        for c in FRAME..=MONTH {
            let pend = g.dirty_count(c);
            let frames = self.frames_until(c, Some(now));
            let quota = if frames == f64::INFINITY { 0 } else { ceil_div(pend, frames) };
            shares[c as usize - 1] = Share { pending: pend, frames, quota };
        }
        Plan { shares, cost: self.cost, frame_budget_nodes: (self.budget / self.cost).floor() }
    }

    // run class c in chunks until `want` nodes are done or the time is over (ignored when
    // forced); -> nodes done
    fn run_for(&mut self, g: &mut Graph, c: Class, want: u64, deadline: f64, forced: bool) -> u64 {
        let mut done: u64 = 0;
        while done < want {
            let n = g.run(c, self.chunk.min(want - done));
            if n == 0 {
                break;
            }
            done += n;
            if !forced && self.now() >= deadline {
                break;
            }
        }
        self.stats.done[c as usize - 1] += done;
        done
    }

    /// one frame's work
    pub fn frame(&mut self, g: &mut Graph) -> FrameResult {
        let t0 = self.now();
        if self.measure {
            if let Some(lf) = self.last_frame {
                if t0 > lf {
                    let fps = 1.0 / (t0 - lf);
                    self.fps = self.fps * 0.9 + fps * 0.1;
                }
            }
        }
        self.last_frame = Some(t0);
        let deadline = t0 + self.budget;
        self.stats.frames += 1;
        // marking first: computing needs it complete
        while g.frontier_size() > 0 {
            g.mark(self.mark_chunk);
            if self.now() >= deadline {
                break;
            }
        }
        let t1 = self.now();
        self.stats.mark_time += t1 - t0;
        if g.frontier_size() > 0 {
            self.stats.unmarked_frames += 1;
            self.stats.frame_time += t1 - t0;
            return FrameResult { work: 0, time: t1 - t0, finished: false };
        }
        // the frame's share of each deadline: done whatever the budget (the budget only limits
        // working ahead; what is due cannot wait)
        let mut work = self.run_for(g, FRAME, u64::MAX, deadline, true);
        for c in TICK..=MONTH {
            let frames = self.frames_until(c, Some(t1));
            if frames < f64::INFINITY {
                let want = ceil_div(g.dirty_count(c), frames);
                if want > 0 {
                    work += self.run_for(g, c, want, deadline, true);
                }
            }
        }
        // work ahead while the budget lasts
        if self.now() < deadline {
            work += self.run_for(g, MONTH, u64::MAX, deadline, false);
        }
        let t2 = self.now();
        if work > 0 {
            let per = (t2 - t1) / work as f64;
            self.cost = self.cost * 0.8 + per * 0.2;
        }
        self.stats.frame_time += t2 - t0;
        self.stats.frame_work += work;
        if t2 > deadline {
            self.stats.over_budget += 1;
        }
        FrameResult { work, time: t2 - t0, finished: g.dirty_count(MONTH) == 0 }
    }

    /// the barrier before a tick: everything due at this tick; -> nodes done (missed work)
    pub fn before_tick(&mut self, g: &mut Graph) -> u64 {
        let t0 = self.now();
        g.mark(u64::MAX);
        let mut c = TICK;
        if self.tick_in_day + 1 >= TICKS_PER_DAY {
            c = DAY;
            if self.day_in_month + 1 >= DAYS_PER_MONTH {
                c = MONTH;
            }
        }
        let w = g.run(c, u64::MAX);
        self.stats.done[c as usize - 1] += w;
        self.stats.barrier_work += w;
        let t1 = self.now();
        self.stats.barrier_time += t1 - t0;
        w
    }

    /// the end of a tick: completes the list of invalidations and advances the date
    pub fn after_tick(&mut self, g: &mut Graph) -> Pending {
        let now = self.now();
        if self.measure {
            if let (Some(lt), Some(ts)) = (self.last_tick, self.tick_seconds) {
                if now > lt {
                    self.tick_seconds = Some(ts * 0.8 + (now - lt) * 0.2);
                }
            }
        }
        self.last_tick = Some(now);
        self.stats.ticks += 1;
        self.tick_in_day += 1;
        if self.tick_in_day >= TICKS_PER_DAY {
            self.tick_in_day = 0;
            self.day_in_month += 1;
            if self.day_in_month >= DAYS_PER_MONTH {
                self.day_in_month = 0;
            }
        }
        let t0 = self.now();
        g.mark(u64::MAX);
        let t1 = self.now();
        self.stats.mark_time += t1 - t0;
        g.pending()
    }
}

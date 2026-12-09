//! `engine.slice` for Rust parts (docs/frame_timing.md; docs/rust_port.md section 5, "Slicing").
//!
//! The platform runs a phase as a Lua coroutine with a deadline (`Runtime::resume_phase`), and the
//! Lua code stops at `slice.check` / `slice.tick` past it, or the patched VM stops it by a count
//! hook (`sim/src/preempt.rs`). Neither reaches into Rust: a hook does not run inside a Rust
//! function, and Rust cannot yield a Lua coroutine from the middle of its own stack. So a Rust part
//! stops itself: its loops ask [`super::Cx::check`] (each object) or [`super::Cx::tick`] (every
//! 32nd small one), which read the deadline set here; past it the part returns from its step with
//! its progress kept in its state, the Lua side (`engine.rust`) yields the coroutine
//! (`slice.pause`), and the next resume runs the next step.
//!
//! The deadline is the one the platform gives `engine.slice` (`Runtime::resume_phase` sets both).
//! It applies in either of the platform's modes (engine.slice's own checks or the VM's hook),
//! since in Rust there is no hook. Without a deadline (a whole tick, a tool, a test) the checks
//! never stop, and a step runs to the end.

use std::cell::Cell;

thread_local! {
    static DEADLINE: Cell<f64> = const { Cell::new(f64::INFINITY) };
}

/// The deadline of the phase's next piece on the platform's clock (`crate::runtime::clock`);
/// infinity: none.
pub fn set_deadline(d: f64) {
    DEADLINE.with(|c| c.set(d));
}

pub fn deadline() -> f64 {
    DEADLINE.with(|c| c.get())
}

/// Whether the deadline has passed (one read of the clock, when there is a deadline).
#[inline]
pub fn past_deadline() -> bool {
    let d = deadline();
    d.is_finite() && crate::runtime::clock() >= d
}

//! The yield hook: where a long piece of graph work may stop (the Lua's `engine.slice` tick).
//!
//! The Lua graph calls `engine.slice.tick(what)` (when the simulation has one) at fixed points of
//! its long walks: every chunk of a buffer's growth, every frontier node marked, every node pulled,
//! every step of a level or need propagation, every modifier node made on demand. In the
//! simulation a phase run in pieces may stop there: the coroutine yields to the frame and resumes
//! later, and nothing else touches the graph in between (sim `docs/frame_timing.md`).
//!
//! Here the same points call a hook the owner installs with [`crate::Graph::set_yield`]. **The
//! assumption** (stream P designs the Rust `slice`): the hook decides by itself whether to stop,
//! and stopping means *blocking* in the hook (the phase runs on a thread or fiber of its own and the
//! hook parks it until its next slice), not unwinding. The graph is consistent at every call, as in
//! the Lua, so a hook may also only measure time. A hook must not touch the graph that called it.
//! With no hook, the points cost a branch.

/// The hook's signature: `what` names the point ("graph grow", "graph mark", "graph pull",
/// "graph needs", "graph levels", "modifier node made"), as the Lua passes it.
pub type YieldHook = Box<dyn FnMut(&'static str) + Send + Sync>;

/// A hook that never stops (the Lua's fallback when there is no `engine.slice`).
#[inline]
pub(crate) fn tick(hook: &mut Option<YieldHook>, what: &'static str) {
    if let Some(h) = hook {
        h(what);
    }
}

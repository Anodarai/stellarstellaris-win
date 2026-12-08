//! Growable arrays for the graph (`graph/buffer.lua`).
//!
//! The graph keeps its nodes and edges in flat arrays (structure of arrays). They grow by a new
//! allocation, the old elements copied and the new ones zeroed a quarter of a megabyte at a time,
//! with the yield hook between (a phase run in pieces may stop in a large array's growth, which one
//! realloc and fill could not; sim `docs/frame_timing.md`). New elements are zero. (The Lua
//! allocates them with malloc to keep a large graph out of the collected heap; Rust has no such
//! heap, so these are plain `Vec`s.)

use crate::slice::{self, YieldHook};

const CHUNK: usize = 262_144;

/// `n` zeroed elements (at least one)
pub(crate) fn new<T: Copy + Default>(n: usize) -> Vec<T> {
    vec![T::default(); n.max(1)]
}

/// `v` grown (or cut) to `new_n` elements, the first kept, the rest zeroed, in chunks with the
/// hook between
pub(crate) fn grow<T: Copy + Default>(v: &mut Vec<T>, new_n: usize, hook: &mut Option<YieldHook>) {
    let per = (CHUNK / std::mem::size_of::<T>().max(1)).max(1);
    let keep = v.len().min(new_n);
    let mut q: Vec<T> = Vec::with_capacity(new_n);
    let mut at = 0;
    while at < keep {
        let n = per.min(keep - at);
        q.extend_from_slice(&v[at..at + n]);
        at += n;
        slice::tick(hook, "graph grow");
    }
    while at < new_n {
        let n = per.min(new_n - at);
        q.resize(at + n, T::default());
        at += n;
        slice::tick(hook, "graph grow");
    }
    *v = q;
}

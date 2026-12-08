//! stellar-graph: the modifier dependency graph of stellarstellaris, `lua/stellar/graph` in Rust.
//!
//! * [`core`]: the graph (nodes, formulas, cached values, lazy chunked invalidation, deadline
//!   classes, incremental topological levels);
//! * [`schedule`]: spreads a graph's pending work over frames by deadline;
//! * [`modifiers`]: the game's modifiers as nodes (definitions, holders, links, sources);
//! * [`nodes`]: the game's modifier nodes mirrored from a capture;
//! * [`economy`]: resource tables as formulas over modifier values;
//! * [`modifier_types`]: the game's modifier types made from its databases ([`script`] is the
//!   parsed-script input it takes);
//! * [`slice`]: the yield hook long work calls (the Lua's `engine.slice.tick`).
//!
//! Every value is the Lua's, bit for bit; see the README for what that rests on.

mod buffer;
pub mod core;
pub mod luasort;
pub mod slice;

pub use crate::core::{Graph, GraphError, NodeId, Op};

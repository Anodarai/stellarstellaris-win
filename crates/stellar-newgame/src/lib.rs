//! stellar-newgame: game creation (`sim/lua/engine/newgame`) in Rust.
//!
//! So far the galaxy generator's geometry, which needs nothing else of the engine:
//!
//! - [`triangle`] (`newgame/triangle.lua`): Triangle's divide-and-conquer Delaunay triangulation,
//!   for the order of its edges (the systems' neighbour lists, the partitions, the hyperlanes);
//! - [`delaunay`] (`newgame/delaunay.lua`): Bowyer-Watson, the edges, and the one Lloyd
//!   relaxation of the stars.
//!
//! The rest of game creation (stars, partitions, lanes, empires, the start) is ported with the
//! engine (stream E in `docs/rust_port.md`) and goes into this crate.

pub mod delaunay;
pub mod fixed;
pub mod galaxy;
pub mod lanes;
pub mod rng;
pub use stellar_luasort as luasort;
pub mod triangle;

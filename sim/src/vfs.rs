//! The game's files as the game sees them, moved to `crates/stellar-vfs` (so that crates below the
//! simulation, `stellar-script-source` first, can use it) and re-exported here.

pub use stellar_vfs::*;

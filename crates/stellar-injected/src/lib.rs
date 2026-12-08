//! stellar-injected: StellarStellaris' DLL in the game (see DESIGN.md).
//!
//! The proxy `version.dll` (crates/stellar-proxy) loads this DLL with the game and calls its
//! export `stellar_start`, which starts the init thread: it analyses the game's executable,
//! finds the functions of `data/functions.tsv` by their stellar-fnmatch signatures, starts the
//! features in `features::start` and then runs the heartbeat every second. The modules below the
//! features (resolution, patterns, memory) work on a PE file too, for the offline tools.

pub mod decode;
pub mod game;
pub mod log;
pub mod memory;
pub mod pattern;
pub mod pe;
pub mod resolve;
pub mod settings;
pub mod signatures;

#[cfg(windows)]
pub mod code_hook;
#[cfg(windows)]
pub mod process;
#[cfg(windows)]
mod dll;
#[cfg(windows)]
pub mod features;
#[cfg(windows)]
pub mod heartbeat;

/// The git hash of this build.
pub const GIT_HASH: &str = env!("STELLAR_GIT_HASH");

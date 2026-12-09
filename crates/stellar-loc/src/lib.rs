//! stellar-loc: the game's localisation texts and how the game formats them.
//!
//! A port of three Lua modules, with their results byte for byte (the oracle, README.md); the Lua
//! is deleted, and `sim/src/loc.rs` serves this crate to the Lua side under the modules' names:
//!
//! - [`Localisation`] (was `sim/lua/engine/localisation.lua`, `engine.localisation`): the texts of `localisation/**/*.yml`
//!   for a language, `$KEY$` references and `[Name]` scripted localisations resolved, and
//!   [`spans`] / [`plain`] for colour codes (`§X … §!`) and icons (`£name£`);
//! - [`loctext`] (was `sim/render/lua/render/loctext.lua`, `render.loctext`): a text with the values the game fills in
//!   at run time (`$NAME$`, `$NAME|format$`) and the number formats;
//! - [`names`] (was `sim/render/lua/render/names.lua`, `render.names`): a save's name blocks localised as the game
//!   shows them.
//!
//! Texts are handled as bytes, as the Lua does, and given back as `String`s (invalid UTF-8, which
//! no vanilla file has, comes back with replacement characters).

mod fxhash;
mod localisation;
pub mod loctext;
mod luastr;
pub mod names;

pub use localisation::{plain, plain_bytes, spans, spans_bytes, DirFiles, FileSet, Localisation, Span};
pub use loctext::{format_with, Value};
pub use names::{NameBlock, NameVar};

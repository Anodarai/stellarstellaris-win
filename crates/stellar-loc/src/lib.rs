//! stellar-loc: the game's localisation texts and how the game formats them.
//!
//! A port of three Lua modules, with their results byte for byte (the oracle test,
//! `tests/oracle.rs`, runs the Lua next to this crate):
//!
//! - [`Localisation`] (`sim/lua/engine/localisation.lua`): the texts of `localisation/**/*.yml`
//!   for a language, `$KEY$` references and `[Name]` scripted localisations resolved, and
//!   [`spans`] / [`plain`] for colour codes (`§X … §!`) and icons (`£name£`);
//! - [`loctext`] (`sim/render/lua/render/loctext.lua`): a text with the values the game fills in
//!   at run time (`$NAME$`, `$NAME|format$`) and the number formats;
//! - [`names`] (`sim/render/lua/render/names.lua`): a save's name blocks localised as the game
//!   shows them.
//!
//! Texts are handled as bytes, as the Lua does, and given back as `String`s (invalid UTF-8, which
//! no vanilla file has, comes back with replacement characters).

mod localisation;
pub mod loctext;
mod luastr;
pub mod names;

pub use localisation::{plain, spans, DirFiles, FileSet, Localisation, Span};
pub use loctext::Value;
pub use names::{NameBlock, NameVar};

//! Paradox script (the Clausewitz/Jomini text format) as Stellaris reads and writes it: the Rust
//! port of the Lua library `stellar-lua-pdxscript`.
//!
//! | | Lua | |
//! |---|---|---|
//! | [`parse`], [`write`], [`unescape`], [`Document`] | `pdxscript.lua` | the tree everything reads |
//! | [`lexer`] | `pdxlexer.lua` | the game's tokenizer, per version |
//! | [`reader`] | `pdxreader.lua` | the game's statement reader, per version |
//! | [`math`] | `pdxmath.lua` | the game's inline math, per version |
//! | [`ast`] | `pdxast.lua` | the lossless, typed syntax tree with diagnostics |
//! | [`versions`] | `pdxversions.lua` | which game versions know a script's keywords |
//!
//! Text is bytes throughout: nothing assumes UTF-8.

use std::borrow::Cow;

pub mod ast;
pub mod lexer;
pub mod math;
pub mod parse;
pub mod reader;
pub mod tree;
mod version;
pub mod versions;
pub mod write;

pub use parse::{parse, ParseError, Warning};
pub use version::compare_versions;
pub use tree::{
    quoted, Block, Builder, Condition, Document, Entries, Entry, Op, Statement, Text, Token, Value,
};
pub use write::{write, write_into};

/// `pdxscript.unescape(text)`: the value of a quoted string, `\"` -> `"` and `\\` -> `\`.
/// (`parse` keeps the escapes: what `\\[` means is up to the reader.)
pub fn unescape(text: &[u8]) -> Cow<'_, [u8]> {
    if !text.contains(&b'\\') {
        return Cow::Borrowed(text);
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' && matches!(text.get(i + 1), Some(b'\\' | b'"')) {
            i += 1;
        }
        out.push(text[i]);
        i += 1;
    }
    Cow::Owned(out)
}

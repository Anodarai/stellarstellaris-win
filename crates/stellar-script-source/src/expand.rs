//! `source.expand`: a block with its `inline_script` statements replaced by the entries of the
//! inline scripts, as the game reads them: `common/inline_scripts/<script>.txt` with `$NAME$`
//! replaced by each parameter in turn (no parameter blocks, no defaults: the game does not handle
//! them there), parsed, and expanded in turn.
//!
//! ```text
//! inline_script = "jobs/soldiers_add"
//! inline_script = { script = jobs/soldiers_add  AMOUNT = 2  TRIGGER = "owner? = { ... }" }
//! ```
//!
//! Nested blocks are expanded too (statements' blocks: not blocks in lists, nor parameter blocks).
//! The entries an inline script adds have an origin ([`ExpandedBlock::inline`]), the location the
//! game gives that content without its line: the location is that of the expanded text ("file:
//! events/x.txt" for a file), and an inline script whose statement ends at line 12 of it (the `}`
//! of `inline_script = { ... }`) adds "file: events/x.txt:12(inline_script)
//! common/inline_scripts/y.txt" (then " line: 3" in the game's locations; inline scripts in inline
//! scripts make a chain). In the instance of a scripted trigger or effect, the game counts the line
//! of an `inline_script` statement from the definition's first line: [`Context::line_base`] is the
//! line before it (0 for a file). Errors (a missing script, a parse error) are collected and the
//! statement is dropped.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use pdxscript::{Block, Builder, Document, Entry, Statement, Value};

use crate::{Error, FileSystem};

/// What an expansion is told and what it finds.
#[derive(Default)]
pub struct Context<'a> {
    /// where the text being expanded is (`file: events/x.txt`); `?` without it
    pub location: Option<&'a [u8]>,
    /// the line before the text's first (0 for a file)
    pub line_base: u32,
    /// missing inline scripts and parse errors, appended in order
    pub errors: Vec<Error>,
    /// the inline script files read (what to expand again when one changes)
    pub used: BTreeSet<String>,
}

impl<'a> Context<'a> {
    pub fn at(location: &'a [u8]) -> Context<'a> {
        Context { location: Some(location), ..Context::default() }
    }
}

type Origins = HashMap<(usize, usize), Arc<[u8]>>;

/// A block of a document made by [`expand`] (or parsed by [`crate::instantiate`]), with the
/// origin of the entries inline scripts added. Cheap to clone.
#[derive(Clone)]
pub struct ExpandedBlock {
    doc: Arc<Document>,
    /// `None`: the document's root; else the block of the root's entry
    entry: Option<usize>,
    origins: Arc<Origins>,
}

impl ExpandedBlock {
    pub(crate) fn plain(doc: Arc<Document>, entry: Option<usize>) -> ExpandedBlock {
        ExpandedBlock { doc, entry, origins: Default::default() }
    }

    pub fn block(&self) -> Block<'_> {
        match self.entry {
            None => self.doc.root(),
            Some(i) => match self.doc.root().get(i) {
                Some(Entry::Statement(Statement { value: Value::Block(b), .. })) => b,
                _ => unreachable!("an expanded block's entry is a statement with a block"),
            },
        }
    }

    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// The origin (the Lua's `inline` field) of entry `i` of `block`, a block of [`Self::block`].
    pub fn inline(&self, block: Block<'_>, i: usize) -> Option<&[u8]> {
        self.origins.get(&(block.id(), i)).map(|o| &**o)
    }

    /// How many entries have an origin.
    pub fn inlined(&self) -> usize {
        self.origins.len()
    }
}

/// Inline scripts nest at most this deep.
const DEPTH: u32 = 32;

fn is_call(s: &Statement<'_>, depth: u32) -> bool {
    depth < DEPTH && s.key.text.eq_ignore_ascii_case(b"inline_script")
}

/// Whether anything in these entries would be expanded.
fn needs<'d>(entries: impl Iterator<Item = Entry<'d>>, depth: u32) -> bool {
    let mut stack: Vec<Block<'d>> = Vec::new();
    let one = |e: Entry<'d>, stack: &mut Vec<Block<'d>>| match e {
        Entry::Statement(s) if is_call(&s, depth) => true,
        Entry::Statement(Statement { value: Value::Block(b), .. }) => {
            stack.push(b);
            false
        }
        _ => false,
    };
    for e in entries {
        if one(e, &mut stack) {
            return true;
        }
        while let Some(b) = stack.pop() {
            for e in b {
                if one(e, &mut stack) {
                    return true;
                }
            }
        }
    }
    false
}

struct Emit<'a, 'c, 'l> {
    fs: &'a FileSystem,
    cx: &'c mut Context<'l>,
    out: Builder,
    origins: Origins,
}

impl Emit<'_, '_, '_> {
    fn origin(&mut self, origin: Option<&Arc<[u8]>>) {
        if let Some(o) = origin {
            self.origins.insert(self.out.next_position(), o.clone());
        }
    }

    /// The entries of one document into the open block, expanded; `origin` is that of the entries
    /// at this level. (Blocks with a stack; inline scripts by recursion, at most `DEPTH` deep.)
    fn entries<'d>(
        &mut self,
        entries: impl Iterator<Item = Entry<'d>>,
        depth: u32,
        location: &[u8],
        line_base: u32,
        origin: Option<&Arc<[u8]>>,
    ) {
        let mut top = entries;
        let mut open: Vec<pdxscript::Entries<'d>> = Vec::new();
        loop {
            let (next, origin) = match open.last_mut() {
                Some(inner) => (inner.next(), None),
                None => (top.next(), origin),
            };
            let Some(entry) = next else {
                if open.pop().is_none() {
                    return;
                }
                // a changed block has no closing line (the Lua's new table has no `last`)
                self.out.set_line(0).close();
                continue;
            };
            match entry {
                Entry::Statement(s) if is_call(&s, depth) => self.call(s, depth, location, line_base),
                Entry::Statement(s) => {
                    self.origin(origin);
                    match s.value {
                        Value::Block(b) if needs(b.iter(), depth) => {
                            self.out.set_line(b.line()).open_statement(s.key, s.op, b.tag());
                            open.push(b.iter());
                        }
                        _ => {
                            self.out.copy(entry);
                        }
                    }
                }
                _ => {
                    self.origin(origin);
                    self.out.copy(entry);
                }
            }
        }
    }

    /// An `inline_script` statement: the entries of its script into the open block.
    fn call(&mut self, s: Statement<'_>, depth: u32, location: &[u8], line_base: u32) {
        let mut script: Option<Vec<u8>> = None;
        let mut params: Vec<(&[u8], Vec<u8>)> = Vec::new();
        match s.value {
            Value::Token(t) => script = Some(t.text.to_vec()),
            Value::Block(b) => {
                for p in b.statements() {
                    let value = match p.value {
                        Value::Token(t) => t.text.to_vec(),
                        Value::Block(v) => v.write(),
                    };
                    if p.key.text.eq_ignore_ascii_case(b"script") {
                        script = Some(value);
                    } else {
                        params.push((p.key.text, value));
                    }
                }
            }
        }
        let script = script.unwrap_or_else(|| b"nil".to_vec());
        let file = [&b"common/inline_scripts/"[..], &script, b".txt"].concat();
        let file = String::from_utf8_lossy(&file).into_owned();
        self.cx.used.insert(file.clone());
        let text = match self.fs.path(&file) {
            Some(_) => self.fs.read(&file),
            None => Err(Error::new("no such file")),
        };
        let tree = text.and_then(|mut text| {
            for (name, value) in &params {
                text = replace_all(text, &[b"$", *name, b"$"].concat(), value);
            }
            pdxscript::parse(text, &file).map_err(|e| Error(e.message))
        });
        match tree {
            Err(why) => {
                let mut m = format!("line {}: inline_script ", s.line).into_bytes();
                m.extend_from_slice(&script);
                m.extend_from_slice(b": ");
                m.extend_from_slice(&why.0);
                self.cx.errors.push(Error(m));
            }
            Ok(tree) => {
                // the game places the call where its statement ends: `inline_script = { ... }` at
                // the line of its '}'
                let end = match s.value {
                    Value::Block(b) => b.last().unwrap_or(s.line),
                    Value::Token(_) => s.line,
                };
                let call_line = i64::from(end) - i64::from(line_base);
                let mut inner = location.to_vec();
                inner.extend_from_slice(format!(":{call_line}(inline_script) {file}").as_bytes());
                let inner: Arc<[u8]> = inner.into();
                self.entries(tree.root().iter(), depth + 1, &inner, 0, Some(&inner));
            }
        }
    }
}

/// Every `find` in text replaced with value, as it is.
fn replace_all(text: Vec<u8>, find: &[u8], value: &[u8]) -> Vec<u8> {
    let found = |from: usize| text[from..].windows(find.len()).position(|w| w == find).map(|i| from + i);
    let Some(mut a) = found(0) else { return text };
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    loop {
        out.extend_from_slice(&text[i..a]);
        out.extend_from_slice(value);
        i = a + find.len();
        match found(i) {
            Some(next) => a = next,
            None => break,
        }
    }
    out.extend_from_slice(&text[i..]);
    out
}

/// The document of `entries` expanded; `wrap`: as the block of a statement (a block that is not a
/// file's keeps its line and tag that way).
fn build<'d>(
    fs: &FileSystem,
    entries: impl Iterator<Item = Entry<'d>>,
    name: &str,
    wrap: Option<(u32, Option<&[u8]>)>,
    cx: &mut Context<'_>,
) -> ExpandedBlock {
    let location = cx.location.unwrap_or(b"?");
    let line_base = cx.line_base;
    let mut e = Emit { fs, cx, out: Builder::with_name(name), origins: HashMap::new() };
    if let Some((line, tag)) = wrap {
        e.out.set_line(line).open_statement("_", pdxscript::Op::Eq, tag);
    }
    e.entries(entries, 0, location, line_base, None);
    ExpandedBlock {
        origins: Arc::new(e.origins),
        // `finish` closes the wrapping statement, without a closing line
        doc: Arc::new(e.out.finish()),
        entry: wrap.map(|_| 0),
    }
}

/// `source.expand(fs, block, errors, 0, location, line_base, used)`: `None` when there is nothing
/// to expand (use the block given), else a new block; the block given is never changed.
pub fn expand(fs: &FileSystem, block: Block<'_>, cx: &mut Context<'_>) -> Option<ExpandedBlock> {
    if !needs(block.iter(), 0) {
        return None;
    }
    // a file's block is the root of its document (id 0): so is its expansion
    let wrap = (block.id() != 0).then(|| (block.line(), block.tag()));
    Some(build(fs, block.iter(), "", wrap, cx))
}

/// [`expand`] of a block holding just this entry (`source.expand(fs, { e }, ...)`): the result's
/// root block has the entry, or what an `inline_script` added in its place.
pub fn expand_entry(fs: &FileSystem, entry: Entry<'_>, cx: &mut Context<'_>) -> Option<ExpandedBlock> {
    needs(std::iter::once(entry), 0).then(|| build(fs, std::iter::once(entry), "", None, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_as_is() {
        assert_eq!(replace_all(b"$A$$A$ $B$".to_vec(), b"$A$", b"$A$x"), b"$A$x$A$x $B$");
        assert_eq!(replace_all(b"abc".to_vec(), b"$A$", b"x"), b"abc");
    }
}

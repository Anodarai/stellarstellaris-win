//! The tree of pdxscript.lua as an arena: a block is a contiguous run of entries (duplicates kept,
//! in source order), tokens are slices of one text buffer. See `parse` for the grammar.
//!
//! ```
//! let doc = pdxscript::parse("a = 1 b = { c d }", "x.txt").unwrap();
//! for entry in doc.root() {
//!     if let pdxscript::Entry::Statement(s) = entry {
//!         println!("{} {}", s.key.to_str_lossy(), s.op.as_str());
//!     }
//! }
//! ```
//!
//! A `Document` is `'static`, `Send` and `Sync`: it can be cached and shared. It is not changed in
//! place; what the Lua code did by editing tables (a save's head, `inline_script` expansion, a new
//! game's tree) is done by building a new document with [`Builder`], copying what is kept.

use std::borrow::Cow;
use std::fmt;

/// An operator. The numbers are the shared store's (`engine/store/core.lua` `OPS`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub enum Op {
    /// `=`
    Eq = 1,
    /// `==`
    EqEq = 2,
    /// `!=`
    Ne = 3,
    /// `<`
    Lt = 4,
    /// `>`
    Gt = 5,
    /// `<=`
    Le = 6,
    /// `>=`
    Ge = 7,
    /// `?=`
    Exists = 8,
}

impl Op {
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::EqEq => "==",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Gt => ">",
            Op::Le => "<=",
            Op::Ge => ">=",
            Op::Exists => "?=",
        }
    }

    pub fn from_bytes(s: &[u8]) -> Option<Op> {
        Some(match s {
            b"=" => Op::Eq,
            b"==" => Op::EqEq,
            b"!=" => Op::Ne,
            b"<" => Op::Lt,
            b">" => Op::Gt,
            b"<=" => Op::Le,
            b">=" => Op::Ge,
            b"?=" => Op::Exists,
            _ => return None,
        })
    }

    pub(crate) fn from_code(code: u8) -> Op {
        match code {
            2 => Op::EqEq,
            3 => Op::Ne,
            4 => Op::Lt,
            5 => Op::Gt,
            6 => Op::Le,
            7 => Op::Ge,
            8 => Op::Exists,
            _ => Op::Eq,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// storage

#[derive(Clone, Copy, Default)]
pub(crate) struct Span {
    pub start: u32,
    pub len: u32,
}

pub(crate) const STATEMENT: u8 = 0;
pub(crate) const TOKEN: u8 = 1;
pub(crate) const BLOCK: u8 = 2;
pub(crate) const CONDITION: u8 = 3;

pub(crate) const KEY_QUOTED: u8 = 1;
pub(crate) const VALUE_QUOTED: u8 = 2;
pub(crate) const NEGATED: u8 = 4;
/// a statement whose value is a block
pub(crate) const VALUE_BLOCK: u8 = 8;

/// One entry, 28 bytes.
#[derive(Clone, Copy)]
pub(crate) struct RawEntry {
    /// a statement's key, or a condition's parameter name
    pub key: Span,
    /// a token value's span; or, for a block (value, bare or condition's), `a.start` is its id
    pub a: Span,
    pub line: u32,
    pub value_line: u32,
    pub kind: u8,
    pub op: u8,
    pub flags: u8,
}

impl RawEntry {
    pub(crate) fn new(kind: u8, line: u32) -> RawEntry {
        RawEntry {
            key: Span::default(),
            a: Span::default(),
            line,
            value_line: line,
            kind,
            op: 0,
            flags: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RawBlock {
    pub start: u32,
    pub len: u32,
    pub line: u32,
    /// 0: none (the file's block)
    pub last: u32,
    /// the tag of a typed block (len 0: none)
    pub tag: Span,
}

/// A parsed file, or a tree made with [`Builder`].
#[derive(Clone)]
pub struct Document {
    pub(crate) text: Vec<u8>,
    pub(crate) entries: Vec<RawEntry>,
    pub(crate) blocks: Vec<RawBlock>,
    pub(crate) root: u32,
    pub(crate) name: String,
    pub(crate) warnings: Vec<crate::parse::Warning>,
}

impl Document {
    /// The block of the file.
    pub fn root(&self) -> Block<'_> {
        Block { doc: self, id: self.root }
    }

    /// The name given to `parse`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What was malformed but accepted, in the order the Lua library lists it.
    pub fn warnings(&self) -> &[crate::parse::Warning] {
        &self.warnings
    }

    /// The text `pdxscript.write` gives for this tree.
    pub fn write(&self) -> Vec<u8> {
        crate::write::write(self.root())
    }

    /// How many entries and blocks the document holds (what a store build will allocate).
    pub fn counts(&self) -> (usize, usize) {
        (self.entries.len(), self.blocks.len())
    }

    #[inline]
    pub(crate) fn slice(&self, s: Span) -> &[u8] {
        &self.text[s.start as usize..(s.start + s.len) as usize]
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Document({:?}, {} entries, {} blocks)",
            self.name,
            self.entries.len(),
            self.blocks.len()
        )
    }
}

// ---------------------------------------------------------------------------------------------
// reading

/// A token: the text as written. A quoted string's text is what is between the quotes, escapes as
/// written ([`Token::unescaped`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub text: &'a [u8],
    pub quoted: bool,
    /// 0 in a built document
    pub line: u32,
}

impl<'a> Token<'a> {
    /// The text, when it is UTF-8.
    pub fn as_str(&self) -> Option<&'a str> {
        std::str::from_utf8(self.text).ok()
    }

    pub fn to_str_lossy(&self) -> Cow<'a, str> {
        String::from_utf8_lossy(self.text)
    }

    /// `\"` and `\\` decoded.
    pub fn unescaped(&self) -> Cow<'a, [u8]> {
        crate::unescape(self.text)
    }
}

impl fmt::Debug for Token<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.quoted {
            write!(f, "\"{}\"", self.to_str_lossy())
        } else {
            write!(f, "{}", self.to_str_lossy())
        }
    }
}

/// A statement's value.
#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Token(Token<'a>),
    Block(Block<'a>),
}

impl<'a> Value<'a> {
    pub fn token(self) -> Option<Token<'a>> {
        match self {
            Value::Token(t) => Some(t),
            Value::Block(_) => None,
        }
    }

    pub fn block(self) -> Option<Block<'a>> {
        match self {
            Value::Block(b) => Some(b),
            Value::Token(_) => None,
        }
    }

    /// A token value's text.
    pub fn text(self) -> Option<&'a [u8]> {
        self.token().map(|t| t.text)
    }
}

/// `key op value`.
#[derive(Clone, Copy, Debug)]
pub struct Statement<'a> {
    pub key: Token<'a>,
    pub op: Op,
    pub value: Value<'a>,
    /// the key's line
    pub line: u32,
}

/// `[[PARAM] ... ]` or `[[!PARAM] ... ]`.
#[derive(Clone, Copy, Debug)]
pub struct Condition<'a> {
    pub param: &'a [u8],
    pub negated: bool,
    /// the entries inside; `body.line()` is the line of the `[[`, `body.last()` that of the `]`
    pub body: Block<'a>,
}

/// One entry of a block.
#[derive(Clone, Copy, Debug)]
pub enum Entry<'a> {
    Statement(Statement<'a>),
    /// a bare value in a list
    Token(Token<'a>),
    /// a block in a list
    Block(Block<'a>),
    Condition(Condition<'a>),
}

impl<'a> Entry<'a> {
    pub fn statement(self) -> Option<Statement<'a>> {
        match self {
            Entry::Statement(s) => Some(s),
            _ => None,
        }
    }

    pub fn token(self) -> Option<Token<'a>> {
        match self {
            Entry::Token(t) => Some(t),
            _ => None,
        }
    }

    pub fn block(self) -> Option<Block<'a>> {
        match self {
            Entry::Block(b) => Some(b),
            _ => None,
        }
    }

    pub fn line(&self) -> u32 {
        match self {
            Entry::Statement(s) => s.line,
            Entry::Token(t) => t.line,
            Entry::Block(b) => b.line(),
            Entry::Condition(c) => c.body.line(),
        }
    }
}

/// A block: `{ ... }`, a file, or the inside of a parameter block.
#[derive(Clone, Copy)]
pub struct Block<'a> {
    pub(crate) doc: &'a Document,
    pub(crate) id: u32,
}

impl<'a> Block<'a> {
    #[inline]
    pub(crate) fn raw(self) -> &'a RawBlock {
        &self.doc.blocks[self.id as usize]
    }

    #[inline]
    pub(crate) fn raw_entries(self) -> &'a [RawEntry] {
        let b = self.raw();
        &self.doc.entries[b.start as usize..(b.start + b.len) as usize]
    }

    /// A number for this block, unique in its document and below `doc.counts().1`.
    pub fn id(self) -> usize {
        self.id as usize
    }

    pub fn len(self) -> usize {
        self.raw().len as usize
    }

    pub fn is_empty(self) -> bool {
        self.raw().len == 0
    }

    /// The line of the `{` (1 for a file, 0 in a built document).
    pub fn line(self) -> u32 {
        self.raw().line
    }

    /// The line of the `}` that closes it, or of the end of the file if nothing does. `None` for a
    /// file's block.
    pub fn last(self) -> Option<u32> {
        match self.raw().last {
            0 => None,
            n => Some(n),
        }
    }

    /// The tag of a typed block (`hsv { ... }`).
    pub fn tag(self) -> Option<&'a [u8]> {
        let t = self.raw().tag;
        (t.len > 0).then(|| self.doc.slice(t))
    }

    /// Entry `i`, from 0.
    pub fn get(self, i: usize) -> Option<Entry<'a>> {
        self.raw_entries().get(i).map(|e| entry(self.doc, e))
    }

    pub fn iter(self) -> Entries<'a> {
        Entries { doc: self.doc, inner: self.raw_entries().iter() }
    }

    /// The statements, in order.
    pub fn statements(self) -> impl DoubleEndedIterator<Item = Statement<'a>> {
        self.iter().filter_map(Entry::statement)
    }

    /// The bare values of a list, in order.
    pub fn tokens(self) -> impl DoubleEndedIterator<Item = Token<'a>> {
        self.iter().filter_map(Entry::token)
    }

    /// The values of every statement with this key (exact bytes), in order.
    pub fn fields<'k>(self, key: &'k [u8]) -> impl DoubleEndedIterator<Item = Value<'a>> + 'k
    where
        'a: 'k,
    {
        let doc = self.doc;
        self.raw_entries()
            .iter()
            .filter(move |e| e.kind == STATEMENT && doc.slice(e.key) == key)
            .map(move |e| value(doc, e))
    }

    /// The first statement's value with this key.
    pub fn field(self, key: &str) -> Option<Value<'a>> {
        self.fields(key.as_bytes()).next()
    }

    /// The last statement's value with this key (how the game reads a member given twice).
    pub fn last_field(self, key: &str) -> Option<Value<'a>> {
        self.fields(key.as_bytes()).next_back()
    }

    /// The text of the first statement with this key, when its value is a token.
    pub fn field_text(self, key: &str) -> Option<&'a [u8]> {
        self.field(key).and_then(Value::text)
    }

    /// The block of the first statement with this key, when its value is one.
    pub fn field_block(self, key: &str) -> Option<Block<'a>> {
        self.field(key).and_then(Value::block)
    }

    /// The text `pdxscript.write` gives for this block.
    pub fn write(self) -> Vec<u8> {
        crate::write::write(self)
    }
}

impl fmt::Debug for Block<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{} entries}}", self.len())
    }
}

impl<'a> IntoIterator for Block<'a> {
    type Item = Entry<'a>;
    type IntoIter = Entries<'a>;
    fn into_iter(self) -> Entries<'a> {
        self.iter()
    }
}

#[derive(Clone)]
pub struct Entries<'a> {
    doc: &'a Document,
    inner: std::slice::Iter<'a, RawEntry>,
}

impl<'a> Iterator for Entries<'a> {
    type Item = Entry<'a>;
    #[inline]
    fn next(&mut self) -> Option<Entry<'a>> {
        self.inner.next().map(|e| entry(self.doc, e))
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl DoubleEndedIterator for Entries<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.inner.next_back().map(|e| entry(self.doc, e))
    }
}

impl ExactSizeIterator for Entries<'_> {}

#[inline]
fn value<'a>(doc: &'a Document, e: &RawEntry) -> Value<'a> {
    if e.flags & VALUE_BLOCK != 0 {
        Value::Block(Block { doc, id: e.a.start })
    } else {
        Value::Token(Token {
            text: doc.slice(e.a),
            quoted: e.flags & VALUE_QUOTED != 0,
            line: e.value_line,
        })
    }
}

#[inline]
fn entry<'a>(doc: &'a Document, e: &RawEntry) -> Entry<'a> {
    match e.kind {
        STATEMENT => Entry::Statement(Statement {
            key: Token { text: doc.slice(e.key), quoted: e.flags & KEY_QUOTED != 0, line: e.line },
            op: Op::from_code(e.op),
            value: value(doc, e),
            line: e.line,
        }),
        TOKEN => Entry::Token(Token {
            text: doc.slice(e.a),
            quoted: e.flags & VALUE_QUOTED != 0,
            line: e.line,
        }),
        BLOCK => Entry::Block(Block { doc, id: e.a.start }),
        _ => Entry::Condition(Condition {
            param: doc.slice(e.key),
            negated: e.flags & NEGATED != 0,
            body: Block { doc, id: e.a.start },
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// the arena being filled (the parser and the builder)

struct Open {
    block: u32,
    /// where this block's entries start in `scratch`
    from: usize,
    condition: bool,
}

/// Entries of open blocks wait on a stack; a block's are moved to the arena when it closes, so
/// that every block's entries are contiguous.
pub(crate) struct Arena {
    pub entries: Vec<RawEntry>,
    pub blocks: Vec<RawBlock>,
    scratch: Vec<RawEntry>,
    open: Vec<Open>,
}

impl Arena {
    pub fn new(entries_hint: usize) -> Arena {
        let root = RawBlock { start: 0, len: 0, line: 1, last: 0, tag: Span::default() };
        let mut blocks = Vec::with_capacity(entries_hint / 4 + 1);
        blocks.push(root);
        Arena {
            entries: Vec::with_capacity(entries_hint),
            blocks,
            scratch: Vec::with_capacity(256),
            open: Vec::with_capacity(16),
        }
    }

    #[inline]
    pub fn push(&mut self, e: RawEntry) {
        self.scratch.push(e);
    }

    pub fn depth(&self) -> usize {
        self.open.len()
    }

    /// The block the next entry goes into and its index there.
    pub fn next_position(&self) -> (usize, usize) {
        match self.open.last() {
            Some(o) => (o.block as usize, self.scratch.len() - o.from),
            None => (0, self.scratch.len()),
        }
    }

    /// The innermost open block and whether it is a condition's.
    pub fn current(&self) -> Option<(&RawBlock, bool)> {
        self.open.last().map(|o| (&self.blocks[o.block as usize], o.condition))
    }

    /// The entry of the innermost open block, in its parent.
    pub fn current_entry(&self) -> Option<&RawEntry> {
        self.open.last().map(|o| &self.scratch[o.from - 1])
    }

    /// Push `e` (a statement, block or condition) and open the block it holds.
    pub fn open(&mut self, mut e: RawEntry, line: u32, tag: Span) {
        let id = self.blocks.len() as u32;
        self.blocks.push(RawBlock { start: 0, len: 0, line, last: 0, tag });
        e.a = Span { start: id, len: 0 };
        let condition = e.kind == CONDITION;
        self.scratch.push(e);
        self.open.push(Open { block: id, from: self.scratch.len(), condition });
    }

    pub fn close(&mut self, last: u32) {
        if let Some(o) = self.open.pop() {
            let b = &mut self.blocks[o.block as usize];
            b.start = self.entries.len() as u32;
            b.len = (self.scratch.len() - o.from) as u32;
            b.last = last;
            self.entries.extend_from_slice(&self.scratch[o.from..]);
            self.scratch.truncate(o.from);
        }
    }

    /// Close the file's block: every other block must be closed.
    pub fn finish_root(&mut self) {
        let b = &mut self.blocks[0];
        b.start = self.entries.len() as u32;
        b.len = self.scratch.len() as u32;
        self.entries.extend_from_slice(&self.scratch);
        self.scratch.clear();
    }
}

// ---------------------------------------------------------------------------------------------
// building

/// A token to build with: bytes, quoted or not, and its line (a [`Token`] keeps its own).
#[derive(Clone, Copy)]
pub struct Text<'a> {
    pub bytes: &'a [u8],
    pub quoted: bool,
    pub line: u32,
}

/// A quoted string (the text as it is written between the quotes: escape it yourself).
pub fn quoted<T: AsRef<[u8]> + ?Sized>(text: &T) -> Text<'_> {
    Text { bytes: text.as_ref(), quoted: true, line: 0 }
}

impl<'a> From<&'a str> for Text<'a> {
    fn from(s: &'a str) -> Self {
        Text { bytes: s.as_bytes(), quoted: false, line: 0 }
    }
}

impl<'a> From<&'a [u8]> for Text<'a> {
    fn from(s: &'a [u8]) -> Self {
        Text { bytes: s, quoted: false, line: 0 }
    }
}

impl<'a> From<&'a String> for Text<'a> {
    fn from(s: &'a String) -> Self {
        Text { bytes: s.as_bytes(), quoted: false, line: 0 }
    }
}

impl<'a> From<Token<'a>> for Text<'a> {
    fn from(t: Token<'a>) -> Self {
        Text { bytes: t.text, quoted: t.quoted, line: t.line }
    }
}

/// Makes a [`Document`] entry by entry, in order. A token's line is that of the [`Text`] it is made
/// of (0 for a string); the lines of braces are what [`Builder::set_line`] says (0: none).
///
/// ```
/// use pdxscript::{quoted, Builder, Op};
/// let mut b = Builder::new();
/// b.assign("date", quoted("2200.01.01"));
/// b.open_statement("flag", Op::Eq, None);
/// b.value("a");
/// b.close();
/// assert_eq!(b.finish().write(), b"date = \"2200.01.01\"\nflag = { a }\n");
/// ```
pub struct Builder {
    text: Vec<u8>,
    arena: Arena,
    name: String,
    line: u32,
}

impl Default for Builder {
    fn default() -> Self {
        Builder::new()
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder { text: Vec::new(), arena: Arena::new(16), name: String::new(), line: 0 }
    }

    pub fn with_name(name: &str) -> Builder {
        let mut b = Builder::new();
        b.name = name.to_string();
        b
    }

    /// Where the next entry goes: the [`Block::id`] it will have and the entry's index in that
    /// block (for what is kept beside the tree, entry by entry).
    pub fn next_position(&self) -> (usize, usize) {
        self.arena.next_position()
    }

    /// The line of the braces (`{`, `}`, `[[`, `]`) opened and closed from now on.
    pub fn set_line(&mut self, line: u32) -> &mut Self {
        self.line = line;
        self
    }

    fn span(&mut self, bytes: &[u8]) -> Span {
        let start = self.text.len() as u32;
        self.text.extend_from_slice(bytes);
        assert!(self.text.len() <= u32::MAX as usize, "pdxscript: a document over 4 GiB");
        Span { start, len: bytes.len() as u32 }
    }

    fn token_entry(&mut self, text: Text<'_>) -> RawEntry {
        let mut e = RawEntry::new(TOKEN, text.line);
        e.a = self.span(text.bytes);
        if text.quoted {
            e.flags |= VALUE_QUOTED;
        }
        e
    }

    fn statement_entry(&mut self, key: Text<'_>, op: Op) -> RawEntry {
        let mut e = RawEntry::new(STATEMENT, key.line);
        e.key = self.span(key.bytes);
        e.op = op as u8;
        if key.quoted {
            e.flags |= KEY_QUOTED;
        }
        e
    }

    /// A bare value (in a list).
    pub fn value<'t>(&mut self, text: impl Into<Text<'t>>) -> &mut Self {
        let e = self.token_entry(text.into());
        self.arena.push(e);
        self
    }

    /// `key = value`.
    pub fn assign<'k, 'v>(&mut self, key: impl Into<Text<'k>>, value: impl Into<Text<'v>>) -> &mut Self {
        self.statement(key, Op::Eq, value)
    }

    /// `key op value`.
    pub fn statement<'k, 'v>(
        &mut self,
        key: impl Into<Text<'k>>,
        op: Op,
        value: impl Into<Text<'v>>,
    ) -> &mut Self {
        let value = value.into();
        let mut e = self.statement_entry(key.into(), op);
        e.a = self.span(value.bytes);
        e.value_line = value.line;
        if value.quoted {
            e.flags |= VALUE_QUOTED;
        }
        self.arena.push(e);
        self
    }

    /// Opens `key op [tag] {`; end it with [`Builder::close`].
    pub fn open_statement<'k>(&mut self, key: impl Into<Text<'k>>, op: Op, tag: Option<&[u8]>) -> &mut Self {
        let mut e = self.statement_entry(key.into(), op);
        e.flags |= VALUE_BLOCK;
        let tag = tag.map(|t| self.span(t)).unwrap_or_default();
        self.arena.open(e, self.line, tag);
        self
    }

    /// Opens a block in a list: `[tag] {`.
    pub fn open_block(&mut self, tag: Option<&[u8]>) -> &mut Self {
        let tag = tag.map(|t| self.span(t)).unwrap_or_default();
        self.arena.open(RawEntry::new(BLOCK, self.line), self.line, tag);
        self
    }

    /// Opens `[[param]` (or `[[!param]`).
    pub fn open_condition(&mut self, param: impl AsRef<[u8]>, negated: bool) -> &mut Self {
        let mut e = RawEntry::new(CONDITION, self.line);
        e.key = self.span(param.as_ref());
        if negated {
            e.flags |= NEGATED;
        }
        self.arena.open(e, self.line, Span::default());
        self
    }

    /// Closes the innermost open block.
    pub fn close(&mut self) -> &mut Self {
        self.arena.close(self.line);
        self
    }

    /// A deep copy of an entry of any document, lines kept.
    pub fn copy(&mut self, entry: Entry<'_>) -> &mut Self {
        // a stack, not recursion: a document may be nested deeper than the thread's stack allows
        let mut open = Vec::new();
        let mut next = Some(entry);
        loop {
            if let Some(block) = next.and_then(|e| self.copy_head(e)) {
                open.push((block.iter(), block.last().unwrap_or(0)));
            }
            let Some((entries, last)) = open.last_mut() else { break };
            next = entries.next();
            if next.is_none() {
                self.arena.close(*last);
                open.pop();
            }
        }
        self
    }

    /// Copies an entry without the entries of its block, which is left open and returned.
    fn copy_head<'a>(&mut self, entry: Entry<'a>) -> Option<Block<'a>> {
        let (e, block) = match entry {
            Entry::Token(t) => {
                self.value(t);
                return None;
            }
            Entry::Statement(s) => match s.value {
                Value::Token(t) => {
                    self.statement(s.key, s.op, t);
                    return None;
                }
                Value::Block(b) => {
                    let mut e = self.statement_entry(s.key.into(), s.op);
                    e.flags |= VALUE_BLOCK;
                    (e, b)
                }
            },
            Entry::Block(b) => (RawEntry::new(BLOCK, b.line()), b),
            Entry::Condition(c) => {
                let mut e = RawEntry::new(CONDITION, c.body.line());
                e.key = self.span(c.param);
                if c.negated {
                    e.flags |= NEGATED;
                }
                (e, c.body)
            }
        };
        let tag = block.tag().map(|t| self.span(t)).unwrap_or_default();
        self.arena.open(e, block.line(), tag);
        Some(block)
    }

    /// Deep copies of every entry of a block (to splice one block's entries into another).
    pub fn copy_entries(&mut self, block: Block<'_>) -> &mut Self {
        for e in block {
            self.copy(e);
        }
        self
    }

    /// The document; blocks still open are closed.
    pub fn finish(mut self) -> Document {
        while self.arena.depth() > 0 {
            self.arena.close(0);
        }
        self.arena.finish_root();
        Document {
            text: self.text,
            entries: self.arena.entries,
            blocks: self.arena.blocks,
            root: 0,
            name: self.name,
            warnings: Vec::new(),
        }
    }
}

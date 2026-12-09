//! pdxast.lua : Paradox script as a full syntax tree: lossless (every byte of the text is in a token
//! or the trivia before one, and printing the tree gives the text back), typed (each value knows
//! what it is: a number, a date, a scope chain, a scripted variable, inline math with its
//! expression, ...), positioned (byte offsets, lines and columns), and read the way a given version
//! of the game reads it, with what that version does differently from what the text says reported
//! as diagnostics. It never fails: what does not fit the grammar is an error node and a diagnostic,
//! and the reading goes on.
//!
//! ```
//! let text = b"a = { b = @[ 1 + x ] } # c\n";
//! let ast = pdxscript::ast::parse(text, &Default::default());
//! assert_eq!(ast.print(), text);
//! ```
//!
//! Lexing is the game's (GetTok): `;` starts a comment like `#`; `(`, `)` and `,` are tokens of
//! their own (punct); `!` starts a comment before 3.x and is a token after; a `?` is part of a word
//! (`?=` is the word `?` and `=`). Two departures, for what the text means rather than how the game
//! splits it: `@[ ... ]` is one math token to its `]` (the game reads the rest with
//! ReadUntilCharacter, to the first `]` too), and `[[NAME]`, `[[!NAME]` and their `]` are tokens of
//! their own inside scripted triggers, effects and values (the game cuts the text there before
//! reading it). Outside a parameter block `[` and `]` are bytes of words, as to the game.
//!
//! Positions here: `from..to` are byte ranges of the text (`from + 1` and `to` are the Lua
//! library's inclusive 1-based offsets); lines and columns count from 1.

use crate::lexer::Lookup;
use crate::parse::is_colour;
use crate::reader::{self, Reading};
use crate::tree::{Builder, Document, Op, Text};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenKind {
    Word,
    String,
    Math,
    Open,
    Close,
    Op,
    /// `[[NAME]` / `[[!NAME]`
    Param,
    /// the `]` that closes a parameter block
    PClose,
    /// `(`, `)`, `,` and a lone `!`
    Punct,
}

impl TokenKind {
    pub fn name(self) -> &'static str {
        match self {
            TokenKind::Word => "WORD",
            TokenKind::String => "STRING",
            TokenKind::Math => "MATH",
            TokenKind::Open => "OPEN",
            TokenKind::Close => "CLOSE",
            TokenKind::Op => "OP",
            TokenKind::Param => "PARAM",
            TokenKind::PClose => "PCLOSE",
            TokenKind::Punct => "PUNCT",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokenKind,
    /// the trivia (blanks and comments) before the token: `lead_from..from`
    pub lead_from: usize,
    pub from: usize,
    pub to: usize,
    pub line: u32,
    pub col: u32,
}

/// An index into [`Ast::tokens`].
pub type TokenId = usize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    /// the byte offset (from 0); `None` for the reader's own messages and bugs
    pub offset: Option<usize>,
    pub line: Option<i64>,
    pub col: Option<u32>,
    pub message: Vec<u8>,
}

/// Inline math as a tree: `+ - * / %`, left associative, `* / %` before `+ -`, unary minus, `( )`,
/// `| |` for the absolute value.
#[derive(Clone, Debug, PartialEq)]
pub enum Math {
    Binary { op: u8, left: Box<Math>, right: Box<Math> },
    Neg(Box<Math>),
    Abs(Box<Math>),
    /// `value` is `None` when the text is no number (`1.2.3`)
    Number { value: Option<f64>, text: Vec<u8> },
    /// a scripted variable or parameter
    Name { name: Vec<u8>, text: Vec<u8> },
}

/// A link of a scope chain: `prefix:name`, or a name; nullable with `?` at its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub prefix: Option<Vec<u8>>,
    pub name: Vec<u8>,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ValueType {
    /// a quoted string: its text, unescaped
    String(Vec<u8>),
    /// `value` is `None` only if the text does not convert
    Number { value: Option<f64>, integer: bool },
    Date,
    Bool(bool),
    Word,
    Scope(Vec<Link>),
    /// `@name`
    Variable(Vec<u8>),
    Math { source: Vec<u8>, expression: Result<Math, Vec<u8>> },
    /// a word with `$NAME$` in it: the names
    Parameter(Vec<Vec<u8>>),
    Punct,
}

impl ValueType {
    pub fn name(&self) -> &'static str {
        match self {
            ValueType::String(_) => "string",
            ValueType::Number { .. } => "number",
            ValueType::Date => "date",
            ValueType::Bool(_) => "bool",
            ValueType::Word => "word",
            ValueType::Scope(_) => "scope",
            ValueType::Variable(_) => "variable",
            ValueType::Math { .. } => "math",
            ValueType::Parameter(_) => "parameter",
            ValueType::Punct => "punct",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Value {
    pub token: TokenId,
    pub kind: ValueType,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub from: usize,
    /// `None` only for a block or condition the file ends inside before any token follows
    pub to: usize,
    pub kind: NodeKind,
}

#[derive(Clone, Debug)]
pub enum NodeKind {
    Statement {
        key: Box<Node>,
        /// `None` for `key {` (read as `key = {`)
        op: Option<TokenId>,
        value: Option<Box<Node>>,
        /// `@name = ...`
        variable: bool,
        missing_operator: bool,
    },
    Value(Value),
    Block { open: TokenId, close: Option<TokenId>, tag: Option<TokenId>, entries: Vec<Node> },
    Condition {
        open: TokenId,
        name: Vec<u8>,
        negated: bool,
        entries: Vec<Node>,
        close: Option<TokenId>,
    },
    Error { token: TokenId, message: &'static str },
}

pub struct Ast<'a> {
    pub source: &'a [u8],
    pub name: String,
    pub tokens: Vec<Token>,
    /// the trivia after the last token starts here
    pub trailing_from: usize,
    pub entries: Vec<Node>,
    pub diagnostics: Vec<Diagnostic>,
    pub profile: reader::Profile,
    /// the line past the last byte
    pub eof_line: u32,
    /// the game's reading (unless `semantic` was false)
    pub reading: Option<Reading>,
}

pub struct Options<'a> {
    pub name: &'a str,
    /// the version to read as (the latest without one)
    pub version: Option<&'a str>,
    /// the static lexer, for the game's reading
    pub lookup: Option<Lookup<'a>>,
    /// run the game's reader too: its bugs and messages become diagnostics
    pub semantic: bool,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Options { name: "", version: None, lookup: None, semantic: true }
    }
}

/// blocks nested deeper than this are read flat (the Lua library's recursion fails far sooner)
const MAX_DEPTH: usize = 2000;

fn blank(c: u8) -> bool {
    matches!(c, 9..=13 | 32)
}

/// the bytes that end a word, as GetTok's: blanks and the bytes that are tokens of their own
fn stops(c: u8) -> bool {
    blank(c)
        || matches!(c, b'{' | b'}' | b'=' | b'<' | b'>' | b'!' | b'"' | b'#' | b';' | b'(' | b')' | b',')
}

struct Lines(Vec<usize>);

impl Lines {
    fn new(text: &[u8]) -> Lines {
        let mut starts = vec![0];
        starts.extend(memchr::memchr_iter(b'\n', text).map(|i| i + 1));
        Lines(starts)
    }

    fn at(&self, offset: usize) -> (u32, u32) {
        let line = self.0.partition_point(|&s| s <= offset).max(1);
        (line as u32, (offset - self.0[line - 1] + 1) as u32)
    }
}

struct Diags<'a> {
    lines: &'a Lines,
    list: Vec<Diagnostic>,
}

impl Diags<'_> {
    fn add(&mut self, severity: Severity, code: &'static str, offset: usize, message: impl Into<Vec<u8>>) {
        let (line, col) = self.lines.at(offset);
        self.list.push(Diagnostic {
            severity,
            code,
            offset: Some(offset),
            line: Some(line as i64),
            col: Some(col),
            message: message.into(),
        });
    }
}

/// the scanner: the tokens of the text, each with the trivia before it
fn scan(text: &[u8], profile: &reader::Profile, diags: &mut Diags<'_>) -> (Vec<Token>, usize) {
    use TokenKind as T;
    let bang_comment = !profile.lexer.bang_token;
    let n = text.len();
    let at = |i: usize| text.get(i).copied();
    let mut tokens = Vec::new();
    let mut pos = if text.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    let mut params = 0u32;
    let mut lead_from = 0;
    loop {
        // trivia: blanks and comments
        while pos < n {
            let c = text[pos];
            if blank(c) {
                pos += 1;
            } else if c == b'#' || c == b';' || (c == b'!' && bang_comment) {
                if c == b';' {
                    diags.add(Severity::Info, "semicolon_comment", pos, "';' starts a comment, as '#' does");
                } else if c == b'!' {
                    diags.add(
                        Severity::Warning,
                        "bang_comment",
                        pos,
                        "'!' starts a comment before 3.x: the rest of the line is not read",
                    );
                }
                pos = memchr::memchr(b'\n', &text[pos..]).map_or(n, |i| pos + i);
            } else {
                break;
            }
        }
        if pos >= n {
            return (tokens, lead_from);
        }
        let c = text[pos];
        let from = pos;
        let mut kind = None;
        if c == b'"' {
            // a quoted string to the next quote with no backslash before it (the end of the file
            // ends it: the game reads it so)
            let (mut e, mut prev) = (pos + 1, 0u8);
            while e < n {
                let x = text[e];
                if x == b'"' && prev != b'\\' {
                    break;
                }
                prev = if prev == b'\\' && (x == b'"' || x == b'\\') { 0 } else { x };
                e += 1;
            }
            if e >= n {
                diags.add(
                    Severity::Error,
                    "unclosed_string",
                    from,
                    "the string is not closed (no '\"'): the game reads it to the end of the file",
                );
                pos = n;
            } else {
                pos = e + 1;
            }
            kind = Some(T::String);
        } else if c == b'{' {
            (kind, pos) = (Some(T::Open), pos + 1);
        } else if c == b'}' {
            (kind, pos) = (Some(T::Close), pos + 1);
        } else if c == b'=' || c == b'<' || c == b'>' {
            (kind, pos) = (Some(T::Op), pos + if at(pos + 1) == Some(b'=') { 2 } else { 1 });
        } else if c == b'!' {
            (kind, pos) = if at(pos + 1) == Some(b'=') {
                (Some(T::Op), pos + 2)
            } else {
                (Some(T::Punct), pos + 1)
            };
        } else if c == b'(' || c == b')' || c == b',' {
            (kind, pos) = (Some(T::Punct), pos + 1);
        } else if c == b'@' && (at(pos + 1) == Some(b'[') || (at(pos + 1) == Some(b'\\') && at(pos + 2) == Some(b'['))) {
            // inline math to its ']'
            let e = memchr::memchr(b']', &text[pos..]).map(|i| pos + i);
            if e.is_none() {
                diags.add(
                    Severity::Error,
                    "unclosed_math",
                    from,
                    "inline math is not closed (no ']'): the game reads past the end of the file",
                );
            }
            (kind, pos) = (Some(T::Math), e.map_or(n, |e| e + 1));
        } else if c == b'[' && at(pos + 1) == Some(b'[') {
            if let Some(end) = param_end(text, pos) {
                (kind, pos) = (Some(T::Param), end);
                params += 1;
            }
        } else if c == b']' && params > 0 {
            (kind, pos) = (Some(T::PClose), pos + 1);
            params -= 1;
        }
        let kind = kind.unwrap_or_else(|| {
            // a word: to a blank or a byte that is a token of its own (a ']' that closes a
            // parameter block too)
            let mut e = pos + 1;
            while e < n && !(stops(text[e]) || (text[e] == b']' && params > 0)) {
                e += 1;
            }
            pos = e;
            T::Word
        });
        tokens.push(Token { kind, lead_from, from, to: pos, line: 0, col: 0 });
        lead_from = pos;
    }
}

/// `^%[%[!?[^%]%s]+%]` at `pos`: where it ends
fn param_end(text: &[u8], pos: usize) -> Option<usize> {
    let name = |from: usize| -> Option<usize> {
        let mut e = from;
        while e < text.len() && text[e] != b']' && !blank(text[e]) {
            e += 1;
        }
        (e > from && text.get(e) == Some(&b']')).then_some(e + 1)
    };
    if text.get(pos + 2) == Some(&b'!') {
        if let Some(e) = name(pos + 3) {
            return Some(e);
        }
    }
    name(pos + 2)
}

// values ------------------------------------------------------------------------------------------

/// the scope chain of a word: links separated by `.`
fn links_of(text: &[u8]) -> Option<Vec<Link>> {
    if !text.contains(&b'.') && !text.contains(&b':') {
        return None;
    }
    Some(
        text.split(|&c| c == b'.')
            .map(|part| {
                let nullable = part.last() == Some(&b'?');
                let part = if nullable { &part[..part.len() - 1] } else { part };
                let word = part.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
                if word > 0 && part.get(word) == Some(&b':') {
                    Link { prefix: Some(part[..word].to_vec()), name: part[word + 1..].to_vec(), nullable }
                } else {
                    Link { prefix: None, name: part.to_vec(), nullable }
                }
            })
            .collect(),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum MathKind {
    Number,
    Name,
    Byte(u8),
}

struct MathParser<'a> {
    tokens: Vec<(MathKind, &'a [u8])>,
    p: usize,
    depth: usize,
}

impl MathParser<'_> {
    fn peek(&self) -> Option<MathKind> {
        self.tokens.get(self.p).map(|t| t.0)
    }

    fn factor(&mut self) -> Result<Math, Vec<u8>> {
        let Some(&(kind, text)) = self.tokens.get(self.p) else {
            return Err(b"the expression ends too soon".to_vec());
        };
        self.depth += 1;
        if self.depth > 500 {
            return Err(b"the expression is nested too deeply".to_vec());
        }
        let out = match kind {
            MathKind::Byte(b'-') => {
                self.p += 1;
                Math::Neg(Box::new(self.factor()?))
            }
            MathKind::Byte(open @ (b'(' | b'|')) => {
                self.p += 1;
                let e = self.expr()?;
                let close = if open == b'(' { b')' } else { b'|' };
                if self.peek() != Some(MathKind::Byte(close)) {
                    return Err([&b"'"[..], &[close], b"' expected"].concat());
                }
                self.p += 1;
                if open == b'(' {
                    e
                } else {
                    Math::Abs(Box::new(e))
                }
            }
            MathKind::Number => {
                self.p += 1;
                let value = std::str::from_utf8(text).ok().and_then(|t| t.parse().ok());
                Math::Number { value, text: text.to_vec() }
            }
            MathKind::Name => {
                self.p += 1;
                Math::Name { name: math_name(text), text: text.to_vec() }
            }
            MathKind::Byte(c) => return Err([&b"unexpected '"[..], &[c], b"'"].concat()),
        };
        self.depth -= 1;
        Ok(out)
    }

    fn binary(&mut self, ops: &[u8], next: fn(&mut Self) -> Result<Math, Vec<u8>>) -> Result<Math, Vec<u8>> {
        let mut left = next(self)?;
        let mut length = 0;
        while let Some(MathKind::Byte(op)) = self.peek() {
            if !ops.contains(&op) {
                break;
            }
            // a left-leaning chain: bounded so that dropping it cannot overflow the stack
            length += 1;
            if length > 4000 {
                return Err(b"the expression is too long".to_vec());
            }
            self.p += 1;
            let right = next(self)?;
            left = Math::Binary { op, left: Box::new(left), right: Box::new(right) };
        }
        Ok(left)
    }

    fn term(&mut self) -> Result<Math, Vec<u8>> {
        self.binary(b"*/%", Self::factor)
    }

    fn expr(&mut self) -> Result<Math, Vec<u8>> {
        self.binary(b"+-", Self::term)
    }
}

/// `@x` is `x`, `$NAME|default$` is `NAME`
fn math_name(text: &[u8]) -> Vec<u8> {
    let t = text.strip_prefix(b"@").unwrap_or(text);
    if t.len() >= 2 && t[0] == b'$' && t[t.len() - 1] == b'$' {
        let end = t[1..].iter().position(|&c| c == b'$' || c == b'|').map_or(t.len(), |i| i + 1);
        return t[1..end].to_vec();
    }
    t.to_vec()
}

/// `pdxast.parse_math`: the expression of inline math (what is between `@[` and `]`) as a tree, or
/// why not.
pub fn parse_math(text: &[u8]) -> Result<Math, Vec<u8>> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut tokens: Vec<(MathKind, &[u8])> = Vec::new();
    let n = text.len();
    let mut i = 0;
    while i < n {
        let c = text[i];
        let from = i;
        let kind;
        if blank(c) {
            i += 1;
            continue;
        } else if c.is_ascii_digit() || c == b'.' {
            while i < n && (text[i].is_ascii_digit() || text[i] == b'.') {
                i += 1;
            }
            kind = MathKind::Number;
        } else if c == b'$' {
            // a parameter, $NAME$ or $NAME|default$, to its closing '$'
            i = memchr::memchr(b'$', &text[i + 1..]).map_or(n, |e| i + 1 + e + 1);
            kind = MathKind::Name;
        } else if c.is_ascii_alphabetic() || c == b'_' || c == b'@' {
            let start = i + (c == b'@') as usize;
            let mut e = start;
            while e < n && word(text[e]) {
                e += 1;
            }
            // `^@?[%w_]+`, else the byte alone
            i = if e > start { e } else { i + 1 };
            kind = MathKind::Name;
        } else {
            i += 1;
            kind = MathKind::Byte(c);
        }
        tokens.push((kind, &text[from..i]));
    }
    let mut p = MathParser { tokens, p: 0, depth: 0 };
    let e = p.expr()?;
    match p.tokens.get(p.p) {
        Some(&(_, text)) => Err([&b"unexpected '"[..], text, b"'"].concat()),
        None => Ok(e),
    }
}

fn digits(s: &[u8]) -> usize {
    s.iter().take_while(|c| c.is_ascii_digit()).count()
}

/// `^%-?%d+%.%d+%.%d+$`
fn is_date(text: &[u8]) -> bool {
    let mut s = text.strip_prefix(b"-").unwrap_or(text);
    for part in 0..3 {
        let n = digits(s);
        if n == 0 {
            return false;
        }
        s = &s[n..];
        if part < 2 {
            match s.split_first() {
                Some((b'.', rest)) => s = rest,
                _ => return false,
            }
        }
    }
    s.is_empty()
}

/// `Some(integer)` for `^[%+%-]?%d+$`, `^[%+%-]?%d*%.%d+$` or `^[%+%-]?%d+%.%d*$`
fn number_form(text: &[u8]) -> Option<bool> {
    let s = match text.first() {
        Some(b'+' | b'-') => &text[1..],
        _ => text,
    };
    let int = digits(s);
    if int == s.len() {
        return (int > 0).then_some(true);
    }
    if s[int] != b'.' {
        return None;
    }
    let frac = digits(&s[int + 1..]);
    (int + 1 + frac == s.len() && int + frac > 0).then_some(false)
}

/// the names of `$NAME$` in a word (`%$([^$|]+)[^$]*%$`)
fn parameters(text: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'$' {
            let name = text[i + 1..].iter().take_while(|&&c| c != b'$' && c != b'|').count();
            if name > 0 {
                let after = i + 1 + name;
                if let Some(close) = memchr::memchr(b'$', &text[after..]) {
                    out.push(text[i + 1..after].to_vec());
                    i = after + close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn value_type(kind: TokenKind, text: &[u8]) -> ValueType {
    match kind {
        TokenKind::String => {
            let end = if text.len() > 1 && text.last() == Some(&b'"') { text.len() - 1 } else { text.len() };
            ValueType::String(crate::unescape(&text[1.min(end)..end]).into_owned())
        }
        TokenKind::Math => {
            let inner = text
                .strip_prefix(b"@[")
                .or_else(|| text.strip_prefix(b"@\\["))
                .map(|r| r.strip_suffix(b"]").unwrap_or(r))
                .unwrap_or(b"");
            ValueType::Math { source: inner.to_vec(), expression: parse_math(inner) }
        }
        TokenKind::Punct => ValueType::Punct,
        _ if text.contains(&b'$') => ValueType::Parameter(parameters(text)),
        _ if text.first() == Some(&b'@') => ValueType::Variable(text[1..].to_vec()),
        _ if text == b"yes" || text == b"no" => ValueType::Bool(text == b"yes"),
        _ if is_date(text) => ValueType::Date,
        _ => match number_form(text) {
            Some(integer) => ValueType::Number {
                value: std::str::from_utf8(text).ok().and_then(|t| t.parse().ok()),
                integer,
            },
            None => match links_of(text) {
                Some(links) => ValueType::Scope(links),
                None => ValueType::Word,
            },
        },
    }
}

// the parser ----------------------------------------------------------------------------------------

/// what an open block is, and what to do with it when it closes
enum Frame {
    File,
    /// a block in a list (or a typed or key-less one): an entry as it is
    Block { node: Node },
    /// a statement's value
    Value { node: Node, key: Node, op: Option<TokenId>, from: usize, variable: bool, missing: bool },
    Condition { node: Node },
}

struct Parser<'a, 'd> {
    text: &'a [u8],
    tokens: Vec<Token>,
    diags: Diags<'d>,
    i: usize,
    stack: Vec<(Frame, Vec<Node>)>,
}

impl Parser<'_, '_> {
    fn token_text(&self, t: TokenId) -> &[u8] {
        let t = &self.tokens[t];
        &self.text[t.from..t.to]
    }

    fn kind(&self, t: TokenId) -> Option<TokenKind> {
        self.tokens.get(t).map(|t| t.kind)
    }

    fn value_node(&self, t: TokenId) -> Node {
        let token = &self.tokens[t];
        let kind = value_type(token.kind, self.token_text(t));
        Node { from: token.from, to: token.to, kind: NodeKind::Value(Value { token: t, kind }) }
    }

    fn add(&mut self, node: Node) {
        self.stack.last_mut().expect("the file").1.push(node);
    }

    fn error(&mut self, t: TokenId, message: &'static str) {
        let (from, to) = (self.tokens[t].from, self.tokens[t].to);
        self.add(Node { from, to, kind: NodeKind::Error { token: t, message } });
    }

    fn block_node(&self, from: usize, open: TokenId, tag: Option<TokenId>) -> Node {
        Node { from, to: from, kind: NodeKind::Block { open, close: None, tag, entries: Vec::new() } }
    }

    /// open a block; past MAX_DEPTH its entries go into the block around it
    fn push(&mut self, frame: Frame) {
        if self.stack.len() < MAX_DEPTH {
            self.stack.push((frame, Vec::new()));
        }
    }

    /// the innermost block is done: `close` is its `}` or `]`, `None` at the end of the file
    fn pop(&mut self, close: Option<TokenId>) {
        let (mut frame, entries) = self.stack.pop().expect("a block");
        let end = close.map(|c| self.tokens[c].to).unwrap_or_else(|| self.tokens.last().map_or(0, |t| t.to));
        let fill = |node: &mut Node| {
            node.to = end;
            match &mut node.kind {
                NodeKind::Block { close: c, entries: e, .. } | NodeKind::Condition { close: c, entries: e, .. } => {
                    *c = close;
                    *e = entries;
                }
                _ => {}
            }
        };
        match &mut frame {
            Frame::File => {}
            Frame::Block { node } | Frame::Condition { node } | Frame::Value { node, .. } => fill(node),
        }
        match frame {
            Frame::File => {}
            Frame::Block { node } | Frame::Condition { node } => self.add(node),
            Frame::Value { node, key, op, from, variable, missing } => self.add(Node {
                from,
                to: node.to,
                kind: NodeKind::Statement {
                    key: Box::new(key),
                    op,
                    value: Some(Box::new(node)),
                    variable,
                    missing_operator: missing,
                },
            }),
        }
    }

    /// a value where one is expected after an operator: a token, a block, a typed block
    fn value_after(&mut self, key: Node, op: TokenId, from: usize) {
        use TokenKind as T;
        let variable = matches!(&key.kind, NodeKind::Value(Value { kind: ValueType::Variable(_), .. }));
        let statement = |value: Option<Box<Node>>, key: Node, to: usize| Node {
            from,
            to,
            kind: NodeKind::Statement {
                key: Box::new(key),
                op: Some(op),
                value,
                variable,
                missing_operator: false,
            },
        };
        let op_text = String::from_utf8_lossy(self.token_text(op)).into_owned();
        let op_end = self.tokens[op].to;
        let t = self.i;
        match self.kind(t) {
            None => {
                self.diags.add(
                    Severity::Error,
                    "no_value",
                    op_end.saturating_sub(1),
                    format!("the file ends after '{op_text}' (no value)"),
                );
                self.add(statement(None, key, op_end));
            }
            Some(T::Open) => {
                self.i += 1;
                let node = self.block_node(self.tokens[t].from, t, None);
                self.push(Frame::Value { node, key, op: Some(op), from, variable, missing: false });
            }
            Some(kind @ (T::Word | T::String | T::Math | T::Punct)) => {
                self.i += 1;
                if kind == T::Word && self.kind(self.i) == Some(T::Open) {
                    let open = self.i;
                    self.i += 1;
                    let node = self.block_node(self.tokens[t].from, open, Some(t));
                    self.push(Frame::Value { node, key, op: Some(op), from, variable, missing: false });
                } else {
                    let value = self.value_node(t);
                    let to = value.to;
                    self.add(statement(Some(Box::new(value)), key, to));
                }
            }
            Some(_) => {
                let at = self.tokens[t].from;
                self.diags.add(
                    Severity::Error,
                    "no_value",
                    at,
                    format!("expected a value after '{op_text}'"),
                );
                self.add(statement(None, key, op_end));
            }
        }
    }

    fn run(&mut self) {
        use TokenKind as T;
        loop {
            let t = self.i;
            let Some(kind) = self.kind(t) else {
                while self.stack.len() > 1 {
                    let (frame, _) = self.stack.last().expect("a block");
                    match frame {
                        Frame::Block { node } | Frame::Value { node, .. } => {
                            if let NodeKind::Block { open, .. } = node.kind {
                                let at = self.tokens[open].from;
                                self.diags.add(
                                    Severity::Warning,
                                    "missing_close",
                                    at,
                                    "the file ends inside this block: the game closes it there",
                                );
                            }
                        }
                        Frame::Condition { node } => {
                            if let NodeKind::Condition { open, .. } = node.kind {
                                let at = self.tokens[open].from;
                                self.diags.add(
                                    Severity::Error,
                                    "unclosed_param",
                                    at,
                                    "the file ends inside this parameter block",
                                );
                            }
                        }
                        Frame::File => {}
                    }
                    self.pop(None);
                }
                return;
            };
            let in_condition = matches!(self.stack.last(), Some((Frame::Condition { .. }, _)));
            let in_block =
                matches!(self.stack.last(), Some((Frame::Block { .. } | Frame::Value { .. }, _)));
            let from = self.tokens[t].from;
            self.i += 1;
            match kind {
                T::Close => {
                    if in_block {
                        self.pop(Some(t));
                    } else if in_condition {
                        self.diags.add(
                            Severity::Error,
                            "close_in_param",
                            from,
                            "'}' inside a parameter block, which ']' closes",
                        );
                        self.error(t, "'}' inside a parameter block");
                    } else {
                        self.diags.add(
                            Severity::Warning,
                            "extra_close",
                            from,
                            "'}' with no block to close: skipped (the game reads on)",
                        );
                        self.error(t, "'}' with no block to close");
                    }
                }
                T::PClose => {
                    if in_condition {
                        self.pop(Some(t));
                    } else {
                        self.error(t, "']' with no '[[NAME]' to close");
                        self.diags.add(Severity::Error, "stray_bracket", from, "']' with no '[[NAME]' to close");
                    }
                }
                T::Param => {
                    let text = self.token_text(t);
                    let inner = &text[2..text.len() - 1];
                    let (negated, name) = match inner.strip_prefix(b"!") {
                        Some(rest) if !rest.is_empty() => (true, rest.to_vec()),
                        _ => (false, inner.to_vec()),
                    };
                    let node = Node {
                        from,
                        to: from,
                        kind: NodeKind::Condition { open: t, name, negated, entries: Vec::new(), close: None },
                    };
                    self.push(Frame::Condition { node });
                }
                T::Open => {
                    let node = self.block_node(from, t, None);
                    self.push(Frame::Block { node });
                }
                T::Op => {
                    // the game reads it as a key and the token after it as its operator: a '}'
                    // there does not close the block
                    let op = String::from_utf8_lossy(self.token_text(t)).into_owned();
                    self.diags.add(
                        Severity::Warning,
                        "stray_operator",
                        from,
                        format!("'{op}' with no key before it: the game reads it as a key"),
                    );
                    self.error(t, "operator with no key");
                    let next = self.i;
                    if self.kind(next) == Some(T::Close) {
                        self.i += 1;
                        let at = self.tokens[next].from;
                        self.diags.add(
                            Severity::Warning,
                            "stray_operator",
                            at,
                            format!("'}}' after '{op}' is read with it: the block stays open"),
                        );
                        self.error(next, "'}' read with a stray operator");
                    }
                }
                T::Word | T::String | T::Math | T::Punct => {
                    // a key, or a bare value
                    let key = self.value_node(t);
                    let next = self.i;
                    match self.kind(next) {
                        Some(T::Op) => {
                            self.i += 1;
                            if kind == T::Word && self.token_text(t) == b"?" {
                                self.diags.add(
                                    Severity::Warning,
                                    "question_operator",
                                    from,
                                    "'?=' is not an operator in Stellaris: the game reads the key '?' (and a word before it as a value)",
                                );
                            }
                            if self.token_text(next) == b"==" {
                                let at = self.tokens[next].from;
                                self.diags.add(
                                    Severity::Warning,
                                    "double_equals",
                                    at,
                                    "'==' is two '=' to the game: the value is '='",
                                );
                            }
                            self.value_after(key, next, from);
                        }
                        Some(T::Open)
                            if !(kind == T::Word && is_colour(self.token_text(t))) && kind != T::Punct =>
                        {
                            self.i += 1;
                            let text = String::from_utf8_lossy(self.token_text(t)).into_owned();
                            self.diags.add(
                                Severity::Warning,
                                "missing_operator",
                                from,
                                // (bytes that are not UTF-8 are replaced here)
                                format!("'{text} {{' read as '{text} = {{'"),
                            );
                            let node = self.block_node(self.tokens[next].from, next, None);
                            self.push(Frame::Value {
                                node,
                                key,
                                op: None,
                                from,
                                variable: false,
                                missing: true,
                            });
                        }
                        Some(T::Open) if kind == T::Word => {
                            self.i += 1;
                            let node = self.block_node(from, next, Some(t));
                            self.push(Frame::Block { node });
                        }
                        _ => self.add(key),
                    }
                }
            }
        }
    }
}

/// `pdxast.parse(text, options)`.
pub fn parse<'a>(text: &'a [u8], options: &Options<'a>) -> Ast<'a> {
    let profile = reader::Profile::of(options.version);
    let lines = Lines::new(text);
    let mut diags = Diags { lines: &lines, list: Vec::new() };
    let (mut tokens, trailing_from) = scan(text, &profile, &mut diags);
    for t in &mut tokens {
        (t.line, t.col) = lines.at(t.from);
    }
    let mut p = Parser { text, tokens, diags, i: 0, stack: vec![(Frame::File, Vec::new())] };
    p.run();
    let Parser { tokens, mut diags, mut stack, .. } = p;
    let entries = stack.pop().expect("the file").1;

    // what this version reads differently from what the text says
    let lexp = &profile.lexer;
    for t in &tokens {
        let s = &text[t.from..t.to];
        if t.kind == TokenKind::Op && (s == b">=" || s == b"<=") && !lexp.comparisons {
            diags.add(
                Severity::Warning,
                "two_token_comparison",
                t.from,
                format!(
                    "'{}' is two tokens before 2.3: the game reads '{}' with the value '='",
                    String::from_utf8_lossy(s),
                    s[0] as char
                ),
            );
        } else if t.kind == TokenKind::Op && s == b"!=" && !lexp.bang_token {
            diags.add(
                Severity::Warning,
                "bang_comment",
                t.from,
                "'!' starts a comment before 3.x: the rest of the line is not read",
            );
        } else if t.kind == TokenKind::Math && !profile.math {
            diags.add(
                Severity::Warning,
                "no_inline_math",
                t.from,
                "inline math is read from 2.3 on: this version reads '@[' as a word",
            );
        } else if t.kind == TokenKind::Word && s.len() > 256 && lexp.long_overflow {
            diags.add(
                Severity::Error,
                "long_token",
                t.from,
                "a token longer than 256 bytes overruns the game's buffer in 1.0.x",
            );
        }
    }
    if lexp.uncertain {
        let version = options.version.unwrap_or("nil");
        diags.add(
            Severity::Info,
            "uncertain_version",
            0,
            format!("the lexer of version {version} was not measured: the profile is that of the version before it"),
        );
    }

    // the game's reading: its messages and bugs
    let reading = options.semantic.then(|| {
        reader::read(
            text,
            profile.clone(),
            reader::Options { name: options.name, lookup: options.lookup, globals: None, inline_script: None },
        )
    });
    let mut list = diags.list;
    if let Some(r) = &reading {
        for bug in &r.bugs {
            list.push(Diagnostic {
                severity: Severity::Warning,
                code: bug.kind,
                offset: None,
                line: Some(bug.line),
                col: Some(1),
                message: bug.message.clone(),
            });
        }
        for message in &r.log {
            list.push(Diagnostic {
                severity: Severity::Warning,
                code: "game_message",
                offset: None,
                line: None,
                col: None,
                message: message.clone(),
            });
        }
    }
    // by line and column; equal ones stay in the order found (the Lua sort leaves them in any)
    list.sort_by_key(|d| (d.line.unwrap_or(i64::MAX), d.col.unwrap_or(0)));
    let eof_line = lines.at(text.len()).0;
    Ast {
        source: text,
        name: options.name.to_string(),
        tokens,
        trailing_from,
        entries,
        diagnostics: list,
        profile,
        eof_line,
        reading,
    }
}

impl<'a> Ast<'a> {
    pub fn text(&self, t: TokenId) -> &'a [u8] {
        let t = &self.tokens[t];
        &self.source[t.from..t.to]
    }

    pub fn lead(&self, t: TokenId) -> &'a [u8] {
        let t = &self.tokens[t];
        &self.source[t.lead_from..t.from]
    }

    pub fn trailing(&self) -> &'a [u8] {
        &self.source[self.trailing_from..]
    }

    /// `pdxast.print`: the tokens with their trivia, in order: the text.
    pub fn print(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.source.len());
        for t in 0..self.tokens.len() {
            out.extend_from_slice(self.lead(t));
            out.extend_from_slice(self.text(t));
        }
        out.extend_from_slice(self.trailing());
        out
    }

    /// `pdxast.walk`: every node in source order, with its parent (`None` at the top).
    pub fn walk(&self, f: &mut dyn FnMut(&Node, Option<&Node>)) {
        let mut stack: Vec<(&Node, Option<&Node>)> = self.entries.iter().rev().map(|e| (e, None)).collect();
        while let Some((node, parent)) = stack.pop() {
            f(node, parent);
            match &node.kind {
                NodeKind::Statement { key, value, .. } => {
                    if let Some(v) = value {
                        stack.push((v, Some(node)));
                    }
                    stack.push((key, Some(node)));
                }
                NodeKind::Block { entries, .. } | NodeKind::Condition { entries, .. } => {
                    stack.extend(entries.iter().rev().map(|e| (e, Some(node))));
                }
                _ => {}
            }
        }
    }

    /// `pdxast.tree`: the tree [`crate::parse`] gives, for code written for it, lines and all. Punct
    /// tokens and error nodes are left out. A statement with no value (an error) gets an empty
    /// unquoted one on line 0.
    pub fn tree(&self) -> Document {
        let mut b = Builder::with_name(&self.name);
        self.build(&mut b, &self.entries);
        b.finish()
    }

    fn token(&self, t: TokenId) -> Text<'a> {
        let s = self.text(t);
        let line = self.tokens[t].line;
        if self.tokens[t].kind == TokenKind::String {
            let end = if s.len() > 1 && s.last() == Some(&b'"') { s.len() - 1 } else { s.len() };
            Text { bytes: &s[1.min(end)..end], quoted: true, line }
        } else {
            Text { bytes: s, quoted: false, line }
        }
    }

    /// The entries of a block node, between the lines of its braces.
    fn build_block(&self, b: &mut Builder, entries: &[Node], close: Option<TokenId>) {
        self.build(b, entries);
        b.set_line(close.map_or(self.eof_line, |c| self.tokens[c].line));
        b.close();
    }

    fn build(&self, b: &mut Builder, entries: &[Node]) {
        let tag = |t: &Option<TokenId>| t.map(|t| self.text(t));
        for e in entries {
            match &e.kind {
                NodeKind::Statement { key, op, value, .. } => {
                    let NodeKind::Value(k) = &key.kind else { continue };
                    let key = self.token(k.token);
                    let op = op.and_then(|o| Op::from_bytes(self.text(o))).unwrap_or(Op::Eq);
                    match value.as_deref() {
                        Some(Node { kind: NodeKind::Block { open, close, tag: t, entries }, .. }) => {
                            b.set_line(self.tokens[*open].line);
                            b.open_statement(key, op, tag(t));
                            self.build_block(b, entries, *close);
                        }
                        Some(Node { kind: NodeKind::Value(v), .. }) => {
                            b.statement(key, op, self.token(v.token));
                        }
                        _ => {
                            b.statement(key, op, "");
                        }
                    }
                }
                NodeKind::Value(v) => {
                    if v.kind != ValueType::Punct {
                        b.value(self.token(v.token));
                    }
                }
                NodeKind::Block { open, close, tag: t, entries } => {
                    b.set_line(self.tokens[*open].line);
                    b.open_block(tag(t));
                    self.build_block(b, entries, *close);
                }
                NodeKind::Condition { open, name, negated, entries, close } => {
                    b.set_line(self.tokens[*open].line);
                    b.open_condition(name, *negated);
                    self.build_block(b, entries, *close);
                }
                NodeKind::Error { .. } => {}
            }
        }
    }
}

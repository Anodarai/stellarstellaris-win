//! pdxscript.lua : the syntax of Paradox script ("pdxscript", the Clausewitz/Jomini text format) as
//! Stellaris 4.5 writes it: source text -> a tree that keeps everything the text says, in order.
//!
//! Lexical rules (found in the 4.5.2 corpus):
//!
//! * UTF-8 with or without a BOM; lines end with LF (a CR is blank). Line numbers count LFs,
//!   columns count bytes from 1.
//! * `#` starts a comment to the end of the line, except inside a quoted string.
//! * A quoted string runs to the next `"` that is not escaped by `\`; it may span lines (vanilla
//!   passes script to inline scripts that way: `TRIGGER = "owner? = { ... }"`). `\"` and `\\`
//!   are escapes; the only one vanilla uses is `\\`.
//! * Operators: `=` `==` `!=` `<` `>` `<=` `>=` and `?=` (a `?` that starts a token and is followed
//!   by `=`). Stellaris writes "if it exists" scopes as `owner? = { }`, so a `?` inside a word is
//!   part of the word: `owner?=` is `owner?` `=`, `owner ?= ` is `owner` `?=`.
//! * Braces `{ }`, and the parameter brackets `[[NAME]`, `[[!NAME]` and `]`.
//! * `@[` or `@\[` starts inline math, which runs to the matching `]` (it may contain spaces,
//!   `|abs|` bars, parameters and scripted variables).
//! * Anything else is a word: a run of bytes other than blanks and `{ } = < > ! " # [ ]`.
//! * A word directly followed by a block is a typed block: `color = hsv { 0.5 0.2 0.8 }`, and, in
//!   a list, `rgb { 1 2 3 }` (rgb, hsv, hsv360 and hex only; see the tolerances).
//!
//! Tolerances. The game loads some malformed text; `parse` accepts these, does what the game does,
//! and lists a [`Warning`]:
//!
//! * `missing_operator`: `key { ... }` where the key is not a colour tag: read as `key = { ... }`.
//!   Vanilla: common/named_colors/01_trait_colors.txt, and .gui/.gfx/.asset files.
//! * `missing_close`: the file ends inside blocks: they are closed there.
//! * `extra_close`: a `}` with no block to close, at the top level: skipped.
//! * `stray_operator`, `bracket_word`.
//!
//! Everything else that does not fit the grammar is an error: `name:line:col: message`.

use std::fmt;

use crate::tree::{
    Arena, Document, RawEntry, Span, BLOCK, CONDITION, KEY_QUOTED, NEGATED, STATEMENT, TOKEN,
    VALUE_BLOCK, VALUE_QUOTED,
};

/// Text that was malformed but accepted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Warning {
    /// `missing_operator`, `missing_close`, `extra_close`, `stray_operator` or `bracket_word`
    pub kind: &'static str,
    pub line: u32,
    pub col: u32,
    /// bytes: it may quote the text
    pub message: Vec<u8>,
}

/// Text that does not fit the grammar.
#[derive(Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: u32,
    pub col: u32,
    /// the Lua library's message, `name:line:col: message` (bytes: it may quote the text)
    pub message: Vec<u8>,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.message))
    }
}

impl fmt::Debug for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ParseError({self})")
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Str,
    Math,
    Open,
    Close,
    Op,
    Param,
    PClose,
    Eof,
}

/// the bytes of a word: all but blanks and the bytes that start another token
const IN_WORD: [bool; 256] = {
    let mut t = [true; 256];
    let stop = b"{}=<>!\"#[] \t\r\n\x0b\x0c";
    let mut i = 0;
    while i < stop.len() {
        t[stop[i] as usize] = false;
        i += 1;
    }
    t
};

/// Lua's `%s` in the C locale
#[inline]
pub(crate) fn is_space(b: u8) -> bool {
    matches!(b, 9..=13 | 32)
}

/// `^%[%[(!?)([^%]%s]+)%]` at `pos`: (negated, name start, name end).
fn param_marker(s: &[u8], pos: usize) -> Option<(bool, usize, usize)> {
    if s.get(pos) != Some(&b'[') || s.get(pos + 1) != Some(&b'[') {
        return None;
    }
    let name = |from: usize| -> Option<usize> {
        let mut e = from;
        while e < s.len() && s[e] != b']' && !is_space(s[e]) {
            e += 1;
        }
        (e > from && s.get(e) == Some(&b']')).then_some(e)
    };
    if s.get(pos + 2) == Some(&b'!') {
        if let Some(e) = name(pos + 3) {
            return Some((true, pos + 3, e));
        }
    }
    name(pos + 2).map(|e| (false, pos + 2, e))
}

struct Lexer<'a> {
    s: &'a [u8],
    name: &'a str,
    pos: usize,
    line: u32,
    line_start: usize,
    // the current token
    tk: Kind,
    tv: Span,
    tl: u32,
    tp: usize,
    tls: usize,
    tneg: bool,
    /// how many parameter blocks are open: outside them `[` and `]` are bytes of words, as they
    /// are to the game's lexer (`log = [from.GetName]` in 2.8's special projects)
    params: u32,
    warnings: Vec<Warning>,
}

fn span(from: usize, to: usize) -> Span {
    Span { start: from as u32, len: (to - from) as u32 }
}

impl<'a> Lexer<'a> {
    fn text(&self, v: Span) -> &'a [u8] {
        &self.s[v.start as usize..(v.start + v.len) as usize]
    }

    /// an error at the current token
    fn fail(&self, message: &[u8]) -> ParseError {
        let col = (self.tp - self.tls + 1) as u32;
        let mut m = format!("{}:{}:{}: ", self.name, self.tl, col).into_bytes();
        m.extend_from_slice(message);
        ParseError { line: self.tl, col, message: m }
    }

    fn warn(&mut self, kind: &'static str, message: Vec<u8>, line: u32, pos: usize, line_start: usize) {
        self.warnings.push(Warning { kind, line, col: (pos - line_start + 1) as u32, message });
    }

    fn warn_here(&mut self, kind: &'static str, message: Vec<u8>) {
        self.warn(kind, message, self.tl, self.tp, self.tls);
    }

    fn bracket_warning(&mut self) {
        let mut m = b"'".to_vec();
        m.extend_from_slice(self.text(self.tv));
        m.extend_from_slice(
            b"' read as one word: outside a parameter block '[' and ']' are bytes of words",
        );
        self.warn_here("bracket_word", m);
    }

    /// a word that starts with `[` or `]` (outside parameter blocks), to a blank or a byte that
    /// starts another token
    fn word_with_brackets(&mut self) {
        let s = self.s;
        let mut e = self.pos + 1;
        while e < s.len() && (IN_WORD[s[e] as usize] || s[e] == b'[' || s[e] == b']') {
            e += 1;
        }
        self.tk = Kind::Word;
        self.tv = span(self.pos, e);
        self.pos = e;
        self.bracket_warning();
    }

    fn lex(&mut self) -> Result<(), ParseError> {
        let s = self.s;
        let n = s.len();
        let mut pos = self.pos;
        // blanks and comments
        while pos < n {
            match s[pos] {
                b'\n' => {
                    self.line += 1;
                    pos += 1;
                    self.line_start = pos;
                }
                b' ' | b'\t' | b'\r' | 11 | 12 => pos += 1,
                b'#' => pos = memchr::memchr(b'\n', &s[pos + 1..]).map_or(n, |i| pos + 1 + i),
                _ => break,
            }
        }
        self.pos = pos;
        self.tl = self.line;
        self.tp = pos;
        self.tls = self.line_start;
        if pos >= n {
            self.tk = Kind::Eof;
            return Ok(());
        }
        let c = s[pos];
        let at = |i: usize| s.get(i).copied();

        if IN_WORD[c as usize] {
            if c == b'@' {
                // inline math: @[ ... ] or @\[ ... ], to the matching ]
                let d = at(pos + 1);
                if d == Some(b'[') || (d == Some(b'\\') && at(pos + 2) == Some(b'[')) {
                    let mut e = pos + if d == Some(b'[') { 2 } else { 3 };
                    let mut depth = 1u32;
                    loop {
                        match at(e) {
                            Some(b']') => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Some(b'[') => depth += 1,
                            Some(b'\n') => {
                                self.line += 1;
                                self.line_start = e + 1;
                            }
                            Some(_) => {}
                            None => return Err(self.fail(b"inline math is not closed (no ']')")),
                        }
                        e += 1;
                    }
                    self.tk = Kind::Math;
                    self.tv = span(pos, e + 1);
                    self.pos = e + 1;
                    return Ok(());
                }
            } else if c == b'?' && at(pos + 1) == Some(b'=') {
                self.tk = Kind::Op;
                self.tv = span(pos, pos + 2);
                self.pos = pos + 2;
                return Ok(());
            }
            let mut e = pos + 1;
            let mut bracketed = false;
            while e < n {
                let x = s[e];
                if IN_WORD[x as usize] {
                    e += 1;
                } else if self.params == 0 && (x == b'[' || x == b']') {
                    e += 1;
                    bracketed = true;
                } else {
                    break;
                }
            }
            self.tk = Kind::Word;
            self.tv = span(pos, e);
            self.pos = e;
            if bracketed {
                self.bracket_warning();
            }
            return Ok(());
        }

        match c {
            b'"' => {
                let mut e = pos + 1;
                loop {
                    let found = if e < n { memchr::memchr3(b'"', b'\\', b'\n', &s[e..]) } else { None };
                    let Some(i) = found else {
                        return Err(self.fail(b"the string is not closed (no '\"')"));
                    };
                    e += i;
                    match s[e] {
                        b'"' => break,
                        b'\\' => {
                            if at(e + 1) == Some(b'\n') {
                                self.line += 1;
                                self.line_start = e + 2;
                            }
                            e += 2;
                        }
                        _ => {
                            self.line += 1;
                            self.line_start = e + 1;
                            e += 1;
                        }
                    }
                }
                self.tk = Kind::Str;
                self.tv = span(pos + 1, e);
                self.pos = e + 1;
            }
            b'{' => {
                self.tk = Kind::Open;
                self.pos = pos + 1;
            }
            b'}' => {
                self.tk = Kind::Close;
                self.pos = pos + 1;
            }
            b'=' | b'<' | b'>' => {
                let len = if at(pos + 1) == Some(b'=') { 2 } else { 1 };
                self.tk = Kind::Op;
                self.tv = span(pos, pos + len);
                self.pos = pos + len;
            }
            b'!' => {
                if at(pos + 1) != Some(b'=') {
                    return Err(self.fail(b"'!' that is not part of '!=' or '[[!'"));
                }
                self.tk = Kind::Op;
                self.tv = span(pos, pos + 2);
                self.pos = pos + 2;
            }
            b'[' => {
                if let Some((negated, from, to)) = param_marker(s, pos) {
                    self.tk = Kind::Param;
                    self.tv = span(from, to);
                    self.tneg = negated;
                    self.pos = to + 1;
                } else if self.params == 0 {
                    self.word_with_brackets();
                } else {
                    return Err(self.fail(
                        b"'[' inside a parameter block that does not start '[[NAME]' or '@['",
                    ));
                }
            }
            // ']'
            _ => {
                if self.params == 0 {
                    self.word_with_brackets();
                } else {
                    self.tk = Kind::PClose;
                    self.pos = pos + 1;
                }
            }
        }
        Ok(())
    }

    fn op_code(&self) -> u8 {
        crate::tree::Op::from_bytes(self.text(self.tv)).map_or(1, |o| o as u8)
    }
}

/// the tags of a typed block that may stand alone in a list (colours); any other word followed by a
/// block there is a key that lacks its `=`
pub(crate) fn is_colour(word: &[u8]) -> bool {
    matches!(word, b"rgb" | b"hsv" | b"hsv360" | b"hex")
}

fn is_value(k: Kind) -> bool {
    matches!(k, Kind::Word | Kind::Str | Kind::Math)
}

/// `[[NAME]` as written, from the open condition's entry
fn condition_name(lx: &Lexer<'_>, e: &RawEntry) -> Vec<u8> {
    let mut m = b"[[".to_vec();
    if e.flags & NEGATED != 0 {
        m.push(b'!');
    }
    m.extend_from_slice(lx.text(e.key));
    m.push(b']');
    m
}

fn body(lx: &mut Lexer<'_>, arena: &mut Arena) -> Result<(), ParseError> {
    lx.lex()?;
    loop {
        let k = lx.tk;
        match k {
            Kind::Word | Kind::Str | Kind::Math => {
                let (ktext, kline, kp, kls) = (lx.tv, lx.tl, lx.tp, lx.tls);
                lx.lex()?;
                if lx.tk == Kind::Op {
                    let (op, opv) = (lx.op_code(), lx.tv);
                    let mut st = RawEntry::new(STATEMENT, kline);
                    st.key = ktext;
                    st.op = op;
                    if k == Kind::Str {
                        st.flags |= KEY_QUOTED;
                    }
                    lx.lex()?;
                    let v = lx.tk;
                    if is_value(v) {
                        let (vtext, vline) = (lx.tv, lx.tl);
                        lx.lex()?;
                        if lx.tk == Kind::Open && v == Kind::Word {
                            // key = hsv { ... }
                            st.flags |= VALUE_BLOCK;
                            arena.open(st, lx.tl, vtext);
                            lx.lex()?;
                        } else {
                            st.a = vtext;
                            st.value_line = vline;
                            if v == Kind::Str {
                                st.flags |= VALUE_QUOTED;
                            }
                            arena.push(st);
                        }
                    } else if v == Kind::Open {
                        st.flags |= VALUE_BLOCK;
                        arena.open(st, lx.tl, Span::default());
                        lx.lex()?;
                    } else {
                        let mut m = if v == Kind::Eof {
                            b"the file ends after '".to_vec()
                        } else {
                            b"expected a value after '".to_vec()
                        };
                        m.extend_from_slice(lx.text(opv));
                        m.push(b'\'');
                        if v == Kind::Eof {
                            m.extend_from_slice(b" (no value)");
                        }
                        return Err(lx.fail(&m));
                    }
                } else if lx.tk == Kind::Open {
                    let word = lx.text(ktext);
                    if k == Kind::Word && is_colour(word) {
                        // rgb { ... } in a list
                        arena.open(RawEntry::new(BLOCK, lx.tl), lx.tl, ktext);
                    } else {
                        let mut m = b"'".to_vec();
                        m.extend_from_slice(word);
                        m.extend_from_slice(b" {' read as '");
                        m.extend_from_slice(word);
                        m.extend_from_slice(b" = {'");
                        lx.warn("missing_operator", m, kline, kp, kls);
                        let mut st = RawEntry::new(STATEMENT, kline);
                        st.key = ktext;
                        st.op = 1;
                        st.flags = VALUE_BLOCK | if k == Kind::Str { KEY_QUOTED } else { 0 };
                        arena.open(st, lx.tl, Span::default());
                    }
                    lx.lex()?;
                } else {
                    // a bare value; the token after it is the next entry
                    let mut t = RawEntry::new(TOKEN, kline);
                    t.a = ktext;
                    if k == Kind::Str {
                        t.flags |= VALUE_QUOTED;
                    }
                    arena.push(t);
                }
            }
            Kind::Open => {
                arena.open(RawEntry::new(BLOCK, lx.tl), lx.tl, Span::default());
                lx.lex()?;
            }
            Kind::Close => {
                match arena.current() {
                    None => {
                        let m = b"'}' with no block to close, skipped".to_vec();
                        lx.warn_here("extra_close", m);
                    }
                    Some((block, true)) => {
                        let line = block.line;
                        let name = condition_name(lx, arena.current_entry().expect("open"));
                        let mut m = b"'}' inside ".to_vec();
                        m.extend_from_slice(&name);
                        m.extend_from_slice(format!(" (line {line}), which ']' closes").as_bytes());
                        return Err(lx.fail(&m));
                    }
                    Some(_) => arena.close(lx.tl),
                }
                lx.lex()?;
            }
            Kind::Param => {
                lx.params += 1;
                let mut c = RawEntry::new(CONDITION, lx.tl);
                c.key = lx.tv;
                if lx.tneg {
                    c.flags |= NEGATED;
                }
                arena.open(c, lx.tl, Span::default());
                lx.lex()?;
            }
            Kind::PClose => {
                if !matches!(arena.current(), Some((_, true))) {
                    return Err(lx.fail(b"']' with no '[[NAME]' to close"));
                }
                arena.close(lx.tl);
                lx.params -= 1;
                lx.lex()?;
            }
            Kind::Op => {
                // the game reads an operator where a key should be as a key, and takes the token
                // after it for its operator: the operator is skipped, and a `}` after it does not
                // close the block (the game's reader has read it)
                let op = lx.text(lx.tv);
                let mut m = b"'".to_vec();
                m.extend_from_slice(op);
                m.extend_from_slice(b"' with no key before it, skipped");
                lx.warn_here("stray_operator", m);
                lx.lex()?;
                if lx.tk == Kind::Close {
                    let mut m = b"'}' after '".to_vec();
                    m.extend_from_slice(op);
                    m.extend_from_slice(b"' read with it: the block stays open");
                    lx.warn_here("stray_operator", m);
                    lx.lex()?;
                }
            }
            Kind::Eof => {
                while arena.depth() > 0 {
                    let (block, condition) = arena.current().expect("open");
                    let line = block.line;
                    if condition {
                        let name = condition_name(lx, arena.current_entry().expect("open"));
                        let mut m = b"the file ends inside ".to_vec();
                        m.extend_from_slice(&name);
                        m.extend_from_slice(format!(" (line {line})").as_bytes());
                        return Err(lx.fail(&m));
                    }
                    let m = format!("the file ends inside the block opened on line {line}, closed there");
                    lx.warn_here("missing_close", m.into_bytes());
                    arena.close(lx.tl);
                }
                return Ok(());
            }
        }
    }
}

/// `pdxscript.parse(text, name)`. The name is used in messages (`<text>` when empty).
pub fn parse(text: impl Into<Vec<u8>>, name: &str) -> Result<Document, ParseError> {
    let name = if name.is_empty() { "<text>" } else { name };
    let text: Vec<u8> = text.into();
    if text.len() >= u32::MAX as usize {
        return Err(ParseError {
            line: 1,
            col: 1,
            message: format!("{name}:1:1: the text is over 4 GiB").into_bytes(),
        });
    }
    let start = if text.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    // a save has about one entry per 16 bytes
    let mut arena = Arena::new(text.len() / 16);
    let mut lx = Lexer {
        s: &text,
        name,
        pos: start,
        line: 1,
        line_start: start,
        tk: Kind::Eof,
        tv: Span::default(),
        tl: 1,
        tp: start,
        tls: start,
        tneg: false,
        params: 0,
        warnings: Vec::new(),
    };
    body(&mut lx, &mut arena)?;
    let warnings = std::mem::take(&mut lx.warnings);
    arena.finish_root();
    Ok(Document {
        text,
        entries: arena.entries,
        blocks: arena.blocks,
        root: 0,
        name: name.to_string(),
        warnings,
    })
}

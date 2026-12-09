//! pdxlexer.lua : the game's script tokenizer (`CTextLexer::GetTok`) of every Stellaris version:
//! the tokens the game reads for any text, with the same ids, text, quoted flag and line counter,
//! and the same state of the file behind them.
//!
//! ```
//! use pdxscript::lexer::{Lexer, Profile};
//! let mut lex = Lexer::new(b"a >= 1", Profile::of(Some("2.8.1")), None);
//! while lex.next() == 1 {
//!     println!("{:?} {:?}", lex.kind, lex.text);
//! }
//! ```
//!
//! `lookup(word) -> id` is the static lexer (`CStaticLexer`), asked with the word in lower case:
//! the game's keywords. Without it a word the static lexer decides has `kind` `None`, `key` (the
//! word in lower case) and `fallback` (the id it gets when the static lexer has no such token).
//!
//! Every rule here was measured: each version's own GetTok was run in an emulator (the Lua
//! library's `oracle/`) and the lexer gives the same calls, field for field. The profiles say
//! where the versions differ.

use std::borrow::Cow;

use crate::version;

/// Token ids (`_CurrTok._LexerToken`): bytes and operators have fixed ids in every version; a word
/// gets the static lexer's id for its name, or NUMBER or STRING.
pub mod id {
    pub const EQUALS: u32 = 1;
    /// only while a quoted string is read; it ends as STRING
    pub const QUOTE: u32 = 2;
    pub const OPEN: u32 = 3;
    pub const CLOSE: u32 = 4;
    pub const LPAREN: u32 = 5;
    pub const RPAREN: u32 = 6;
    pub const COMMA: u32 = 8;
    /// `#` or `;` (and `!` before 3.x) to the end of the line: skipped
    pub const COMMENT: u32 = 9;
    /// a word of digits, `.` and `-`, or any word starting with a digit or `-`
    pub const NUMBER: u32 = 12;
    /// inline math's result (`pdxmath`)
    pub const RESULT: u32 = 13;
    /// a quoted string, or a word the static lexer does not know
    pub const STRING: u32 = 15;
    /// what the readers set when GetTok returns 0
    pub const EOF: u32 = 19;
    pub const GREATER: u32 = 467;
    pub const LESS: u32 = 468;
    /// `>=` (from 2.x)
    pub const GREATER_EQ: u32 = 971;
    pub const LESS_EQ: u32 = 972;
    /// `!` (from 3.x; also the id of the word NOT)
    pub const NOT: u32 = 1062;
    pub const NOT_EQ: u32 = 1063;
}

/// How a version's lexer reads, from the first version measured to read so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub version: &'static str,
    /// `>=` and `<=` are one token, and after `<` or `>` the next byte is read (and put back unless
    /// it is `=`); before, `<` and `>` are tokens of one byte, alone
    pub comparisons: bool,
    /// `!` is NOT and `!=` NOT_EQ; before, `!` starts a comment like `#`
    pub bang_token: bool,
    /// a NUL byte ends a token's text and an empty word is a token of id 0; later the text keeps
    /// NUL bytes and an empty word is a NUMBER
    pub nul_ends: bool,
    /// the readers read the rest of an inline math token (`@[ ... ]`) with ReadUntilCharacter
    pub read_math: bool,
    /// a token longer than 256 bytes overruns the token's buffer (1.0.x, a bug: not imitated, but
    /// `long_tokens` counts them)
    pub long_overflow: bool,
    /// the word `not` is the id of `!` (3.x), known without a lookup
    pub not_keyword: bool,
    pub for_version: Option<String>,
    pub uncertain: bool,
}

const VERSIONS: [&str; 4] = ["1.0.0", "1.1.0", "2.3.0", "3.12.5"];

impl Profile {
    /// `pdxlexer.profile(version)`: the lexer of that version (the latest profile at or before
    /// it), or the latest.
    pub fn of(version: Option<&str>) -> Profile {
        let i = version::chosen(&VERSIONS, version);
        Profile {
            version: VERSIONS[i],
            comparisons: i >= 2,
            bang_token: i >= 3,
            nul_ends: i < 2,
            read_math: i >= 2,
            long_overflow: i == 0,
            not_keyword: i >= 3,
            for_version: version.map(str::to_string),
            uncertain: version.is_some_and(|v| version::uncertain(&VERSIONS, v)),
        }
    }
}

impl Default for Profile {
    fn default() -> Self {
        Profile::of(None)
    }
}

/// iswspace of the byte as a signed char
#[inline]
fn space(c: u8) -> bool {
    matches!(c, 9..=13 | 32)
}

pub type Lookup<'a> = &'a dyn Fn(&[u8]) -> Option<u32>;

/// A `CTextLexer` over a `CMemoryFile` holding the text (a BOM included: only name lists have it
/// removed), as the game makes them: line 1, nothing read.
pub struct Lexer<'a> {
    src: &'a [u8],
    pub profile: Profile,
    lookup: Option<Lookup<'a>>,
    /// the token's id; `None` for a word the static lexer decides, without a lookup
    pub kind: Option<u32>,
    pub text: Cow<'a, [u8]>,
    pub quoted: bool,
    /// the size of the token's buffer (the text and a NUL; 2 for "")
    pub size: usize,
    /// where the token starts in the text (its first byte, 1-based; 0 before any)
    pub at: usize,
    /// the file's line counter
    pub line: i64,
    /// the last byte read
    pub last: u8,
    /// the put-back flag
    pub ungot: bool,
    /// the read position (it advances past the end)
    pub pos: usize,
    peeked: bool,
    peek_rc: i32,
    /// the last `next` returned 0 after a word, which the token holds (the readers never see it)
    pub end_word: bool,
    /// a word the static lexer was asked about: its key, and the id it gets if it has none
    pub key: Option<Vec<u8>>,
    pub fallback: Option<u32>,
    /// the line of each backslash the game warns about
    pub warnings: Vec<i64>,
    /// tokens longer than 256 bytes
    pub long_tokens: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8], profile: Profile, lookup: Option<Lookup<'a>>) -> Lexer<'a> {
        Lexer {
            src,
            profile,
            lookup,
            kind: Some(0),
            text: Cow::Borrowed(b""),
            quoted: false,
            size: 1,
            at: 0,
            line: 1,
            last: 0,
            ungot: false,
            pos: 0,
            peeked: false,
            peek_rc: 0,
            end_word: false,
            key: None,
            fallback: None,
            warnings: Vec::new(),
            long_tokens: 0,
        }
    }

    /// `CMemoryFile::Get`: the line counts the line feed read before; a byte put back is given
    /// again; otherwise the next byte, or 255 past the end (where the position still advances).
    #[inline]
    fn get(&mut self) -> u8 {
        if self.last == b'\n' {
            self.line += 1;
        }
        if self.ungot {
            self.ungot = false;
            return self.last;
        }
        let c = self.src.get(self.pos).copied().unwrap_or(255);
        self.last = c;
        self.pos += 1;
        c
    }

    /// `CFile::UnGet`: the next Get gives the last byte again; a line feed put back lowers the
    /// line until it is read again.
    fn unget(&mut self) {
        self.ungot = true;
        if self.last == b'\n' {
            self.line -= 1;
        }
    }

    /// bytes `from..to` of the text, clamped
    fn sub(&self, from: usize, to: usize) -> &'a [u8] {
        let to = to.min(self.src.len());
        &self.src[from.min(to)..to]
    }

    /// the token covers these bytes: with `nul_ends`, up to a NUL
    fn set_text(&mut self, mut s: Cow<'a, [u8]>) {
        if self.profile.nul_ends {
            if let Some(z) = memchr::memchr(0, &s) {
                match &mut s {
                    Cow::Borrowed(b) => *b = &b[..z],
                    Cow::Owned(v) => v.truncate(z),
                }
            }
        }
        if s.len() > 256 {
            self.long_tokens += 1;
        }
        self.text = s;
    }

    /// the id of a byte that is a token of its own (it also ends a word)
    fn single(&self, c: u8) -> Option<u32> {
        Some(match c {
            b'"' => id::QUOTE,
            b'#' | b';' => id::COMMENT,
            b'(' => id::LPAREN,
            b')' => id::RPAREN,
            b',' => id::COMMA,
            b'<' => id::LESS,
            b'=' => id::EQUALS,
            b'>' => id::GREATER,
            b'{' => id::OPEN,
            b'}' => id::CLOSE,
            b'!' if self.profile.bang_token => id::NOT,
            b'!' => id::COMMENT,
            _ => return None,
        })
    }

    fn with_equals(&self, token: u32) -> Option<u32> {
        match token {
            id::GREATER if self.profile.comparisons => Some(id::GREATER_EQ),
            id::LESS if self.profile.comparisons => Some(id::LESS_EQ),
            id::NOT if self.profile.bang_token => Some(id::NOT_EQ),
            _ => None,
        }
    }

    fn punct(&mut self, token: u32, c: u8) {
        self.kind = Some(token);
        self.text = Cow::Owned(vec![c]);
        self.size = 2;
    }

    /// GetTok without the peek and the static lexer: (1 a token or 0 the end of the file, whether
    /// it read a word, whose id is decided after)
    fn gettok(&mut self) -> (i32, bool) {
        let length = self.src.len();
        loop {
            // blanks
            let mut c = self.get();
            if self.pos <= length {
                while space(c) {
                    c = self.get();
                    if self.pos > length {
                        break;
                    }
                }
            }
            if self.pos > length && c == 255 {
                return (0, false);
            }
            let at = self.pos;
            let single = self.single(c);
            self.at = at;
            self.quoted = false;
            let Some(token) = single else {
                // a word: to a blank (read) or a byte that is a token of its own (put back), or
                // the end of the file
                c = self.get();
                if self.pos <= length {
                    while !(space(c) || self.single(c).is_some()) {
                        c = self.get();
                        if self.pos > length {
                            break;
                        }
                    }
                }
                if self.single(c).is_some() {
                    self.unget();
                }
                let raw = self.sub(at - 1, self.pos - 1);
                self.set_text(Cow::Borrowed(raw));
                self.size = raw.len() + 1;
                if c == 255 && self.pos > length {
                    // the token holds the word, but GetTok says the file ended
                    return (0, true);
                }
                return (1, true);
            };
            if token == id::COMMENT {
                // to a line feed (read), then the next token
                self.punct(id::COMMENT, c);
                c = self.get();
                if self.pos <= length {
                    while c != b'\n' {
                        c = self.get();
                        if self.pos > length {
                            break;
                        }
                    }
                }
            } else if token == id::QUOTE {
                // to the next quote with no backslash before it; `\"` and `\\` lose their
                // backslash, any other backslash stays (and the game warns)
                let mut parts: Vec<u8> = Vec::new();
                let mut cut = false;
                let (mut from, mut prev) = (at, 0u8);
                c = self.get();
                if self.pos <= length {
                    loop {
                        if c == b'"' && prev != b'\\' {
                            break;
                        }
                        if prev == b'\\' && (c == b'"' || c == b'\\') {
                            parts.extend_from_slice(self.sub(from, self.pos - 2));
                            cut = true;
                            from = self.pos - 1;
                            prev = 0;
                        } else {
                            if prev == b'\\' {
                                self.warnings.push(self.line);
                            }
                            prev = c;
                        }
                        c = self.get();
                        if self.pos > length {
                            break;
                        }
                    }
                }
                // to the closing quote (left out), or to the end of the file
                let tail = self.sub(from, self.pos - 1);
                let text = if cut {
                    parts.extend_from_slice(tail);
                    Cow::Owned(parts)
                } else {
                    Cow::Borrowed(tail)
                };
                self.kind = Some(id::STRING);
                self.quoted = true;
                self.size = (text.len() + 1).max(2);
                self.set_text(text);
                return (1, false);
            } else {
                match self.with_equals(token) {
                    Some(combined) => {
                        if self.get() == b'=' {
                            self.kind = Some(combined);
                            self.text = Cow::Owned(vec![c, b'=']);
                            self.size = 3;
                        } else {
                            self.unget();
                            self.punct(token, c);
                        }
                    }
                    None => self.punct(token, c),
                }
                return (1, false);
            }
        }
    }

    /// the id of a word: NUMBER if it starts with a digit or `-`, else the static lexer's token
    /// (unless that is NUMBER), else NUMBER if it has only digits, `.` and `-`, else STRING. The
    /// game reads the word as a C string.
    fn classify(&mut self) {
        let word = cstr(&self.text);
        let c = word.first().copied();
        if c.is_none() && self.profile.nul_ends {
            self.kind = Some(0);
            return;
        }
        if c.is_some_and(|c| c.is_ascii_digit() || c == b'-') {
            self.kind = Some(id::NUMBER);
            return;
        }
        let key = word.to_ascii_lowercase();
        let fallback = if numeric_bytes(word) { id::NUMBER } else { id::STRING };
        let mut found = self.lookup.and_then(|f| f(&key));
        if found.is_none() && self.profile.not_keyword && key == b"not" {
            found = Some(id::NOT);
        }
        let mut kind = found.filter(|&f| f != id::NUMBER);
        if kind.is_none() && (self.lookup.is_some() || fallback == id::NUMBER) {
            kind = Some(fallback);
        }
        self.key = Some(key);
        self.fallback = Some(fallback);
        self.kind = kind;
    }

    /// GetTok: 1 or 0. While a peek is pending it only returns its result.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> i32 {
        if self.peeked {
            self.peeked = false;
            return self.peek_rc;
        }
        let (rc, word) = self.gettok();
        self.key = None;
        self.fallback = None;
        if word {
            self.classify();
        }
        self.end_word = rc == 0 && word;
        rc
    }

    /// `CLexer::Peek`: GetTok once, its result kept for the next GetTok; EOF (19) at the end.
    pub fn peek(&mut self) -> Option<u32> {
        if !self.peeked {
            self.peek_rc = self.next();
            if self.peek_rc == 0 {
                self.kind = Some(id::EOF);
            }
            self.peeked = true;
        }
        self.kind
    }

    /// `CTextLexer::ReadUntilCharacter` (2.x on): the raw bytes up to that byte, which is read and
    /// left out; `None` when the file ends first (the game reads on past the end).
    pub fn read_until(&mut self, stop: u8) -> Option<&'a [u8]> {
        let length = self.src.len();
        let mut c = self.get();
        let from = self.pos;
        while c != stop {
            if self.pos > length && c == 255 {
                return None;
            }
            c = self.get();
        }
        Some(self.sub(from - 1, self.pos - 1))
    }
}

/// a text as a C string: up to its first NUL byte
pub(crate) fn cstr(s: &[u8]) -> &[u8] {
    memchr::memchr(0, s).map_or(s, |z| &s[..z])
}

/// `^[%d%.%-]*$`
pub(crate) fn numeric_bytes(s: &[u8]) -> bool {
    s.iter().all(|&c| c.is_ascii_digit() || c == b'.' || c == b'-')
}

/// Whether the readers read the rest of this token's inline math with ReadUntilCharacter: an
/// unquoted token `@[...` that does not end in `]`.
pub fn reads_math(profile: &Profile, text: &[u8], quoted: bool) -> bool {
    profile.read_math && !quoted && text.starts_with(b"@[") && text.last() != Some(&b']')
}

/// One GetTok call ([`tokenize`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub rc: i32,
    pub kind: Option<u32>,
    pub quoted: bool,
    pub text: Vec<u8>,
    pub size: usize,
    pub line: i64,
    pub pos: usize,
    pub last: u8,
    pub ungot: bool,
    pub at: usize,
    pub key: Option<Vec<u8>>,
    pub fallback: Option<u32>,
    /// inline math read after the token, and the line after it
    pub math: Option<(Vec<u8>, i64)>,
}

#[derive(Clone, Debug, Default)]
pub struct Calls {
    pub calls: Vec<Call>,
    pub error: Option<String>,
    pub warnings: Vec<i64>,
    pub long_tokens: usize,
}

/// `pdxlexer.tokenize`: every GetTok call to the first that returns 0 (included). With
/// `read_math`, inline math is read after its token as the readers do.
pub fn tokenize<'a>(
    text: &'a [u8],
    profile: Profile,
    lookup: Option<Lookup<'a>>,
    read_math: bool,
) -> Calls {
    let mut lex = Lexer::new(text, profile, lookup);
    let mut out = Calls::default();
    loop {
        let rc = lex.next();
        let mut call = Call {
            rc,
            kind: lex.kind,
            quoted: lex.quoted,
            text: lex.text.to_vec(),
            size: lex.size,
            line: lex.line,
            pos: lex.pos,
            last: lex.last,
            ungot: lex.ungot,
            at: lex.at,
            key: lex.key.clone(),
            fallback: lex.fallback,
            math: None,
        };
        if rc == 1 && read_math && reads_math(&lex.profile, &lex.text, lex.quoted) {
            match lex.read_until(b']') {
                Some(math) => call.math = Some((math.to_vec(), lex.line)),
                None => {
                    out.calls.push(call);
                    out.error = Some(format!(
                        "line {}: inline math without ']': end of file",
                        lex.line
                    ));
                    break;
                }
            }
        }
        out.calls.push(call);
        if rc == 0 {
            break;
        }
    }
    out.warnings = std::mem::take(&mut lex.warnings);
    out.long_tokens = lex.long_tokens;
    out
}

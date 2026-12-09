//! pdxreader.lua : the game's statement reader (CReader::ReadSimpleStatement in CPersistent::Read)
//! of every Stellaris version: what the game reads from script text as statements, keys, operators
//! and values, with its scripted variables (`@x = 5`, `@x`) and inline math (`@[ ... ]`), and the
//! messages it logs.
//!
//! It reads every block as statements, as an object's members are read (a member that is a list
//! reads its block with other readers, which this is not about). A statement whose value is `{`
//! (or that has no operator and is followed by `{`) holds the statements of that block.
//!
//! This is a literal model of the game's code: it reproduces what the game does, also where that is
//! not what the script meant, so that it can be checked against the game itself. The places where
//! the game does what nobody meant are reported in [`Reading::bugs`]:
//!
//! * `variable_value_eats` (2.x on): a variable defined from another variable or inline math
//!   (`@a = @b`) makes the reader skip the token after it
//! * `math_at_end` (2.x on): inline math as the last value of a file: the game reads past the end
//!   of the file for a `]` (it hangs); here the read stops
//! * `stale_key`: a statement read where only a variable definition or the end of the file was:
//!   the game hands its object the previous statement's key again
//! * `math_crash`: inline math the game's process dies on

use std::collections::HashMap;

use crate::lexer::{self, id, Lexer, Lookup};
use crate::math;
use crate::version;

/// How a version's reader reads, from the first version measured to read so.
#[derive(Clone, Debug)]
pub struct Profile {
    pub version: &'static str,
    /// `RegisterVariable` (1.x); from 2.x `RegisterVariableInList`
    pub v1_variables: bool,
    /// the reader's messages end in ` file: <name> line: <n>` (2.x on)
    pub located: bool,
    /// inline math is read (2.x on)
    pub math: bool,
    /// `inline_script = ...` is read from the game's files (3.x on: here counted, and read as
    /// nothing)
    pub inline_script: bool,
    /// a `}` where a value should be is a NUMBER "4" (1.x), else a `}` token
    pub close_is_number: bool,
    pub for_version: Option<String>,
    pub uncertain: bool,
    pub lexer: lexer::Profile,
    pub math_profile: Option<math::Profile>,
}

const VERSIONS: [&str; 3] = ["1.0.0", "2.3.0", "3.12.5"];

impl Profile {
    /// `pdxreader.profile(version)`: the reader's profile, with the lexer's and the math's.
    pub fn of(version: Option<&str>) -> Profile {
        let i = version::chosen(&VERSIONS, version);
        let lexer = lexer::Profile::of(version);
        let math = i >= 1;
        Profile {
            version: VERSIONS[i],
            v1_variables: i == 0,
            located: i >= 1,
            math,
            inline_script: i >= 2,
            close_is_number: i == 0,
            for_version: version.map(str::to_string),
            uncertain: lexer.uncertain,
            math_profile: if math { math::Profile::of(version).ok() } else { None },
            lexer,
        }
    }

    /// the token ids taken for an operator after a key: `= < >` in 1.x; from 2.x
    /// CToken::MatchComparisons (`< > <= >=` and, from 3.x, `!=`)
    fn is_operator(&self, kind: Option<u32>) -> bool {
        match kind {
            Some(id::EQUALS | id::GREATER | id::LESS) => true,
            Some(id::GREATER_EQ | id::LESS_EQ) => self.math,
            Some(id::NOT_EQ) => self.inline_script,
            _ => false,
        }
    }
}

impl Default for Profile {
    fn default() -> Self {
        Profile::of(None)
    }
}

/// A token as the reader holds it. `id` is `None` for a word the static lexer decides.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Token {
    pub id: Option<u32>,
    pub text: Vec<u8>,
    pub quoted: bool,
    /// inline math this version does not evaluate
    pub unevaluated: bool,
}

impl Token {
    fn new(id: u32, text: &[u8]) -> Token {
        Token { id: Some(id), text: text.to_vec(), quoted: false, unevaluated: false }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Statement {
    pub key: Token,
    pub op: Option<Token>,
    pub value: Option<Token>,
    /// the token read after the key when it is no operator
    pub next: Option<Token>,
    pub block: Option<Vec<Statement>>,
}

// the derived drop would recurse once per level of nesting
impl Drop for Statement {
    fn drop(&mut self) {
        let mut rest = self.block.take().unwrap_or_default();
        while let Some(mut statement) = rest.pop() {
            rest.extend(statement.block.take().unwrap_or_default());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bug {
    pub kind: &'static str,
    pub line: i64,
    pub message: Vec<u8>,
}

/// What `pdxreader.read` gives.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub statements: Vec<Statement>,
    /// the variables defined (`@x`), in order
    pub variables: Vec<Vec<u8>>,
    pub log: Vec<Vec<u8>>,
    pub bugs: Vec<Bug>,
    pub inline_scripts: usize,
}

#[derive(Default)]
pub struct Options<'a> {
    /// for messages
    pub name: &'a str,
    /// the static lexer
    pub lookup: Option<Lookup<'a>>,
    /// scripted variables of other files (name without `@` -> value)
    pub globals: Option<&'a HashMap<Vec<u8>, Token>>,
    /// `options.inline_script`: called for each `inline_script` statement (3.x on), which is
    /// otherwise counted and read as nothing. Of an `inline_script = {`, only the `{` has been
    /// read: the callback reads the block ([`Reader::block`]), or its statements are read as those
    /// of the block around it. (`Fn`: a block it reads may hold another.)
    pub inline_script: Option<&'a InlineScript>,
}

/// [`Options::inline_script`]'s callback.
pub type InlineScript = dyn for<'r> Fn(&Statement, &mut Reader<'r>);

/// The reader in the middle of a text, as [`Options::inline_script`]'s callback sees it.
pub struct Reader<'a> {
    inline_script: Option<&'a InlineScript>,
    lex: Lexer<'a>,
    profile: Profile,
    name: &'a str,
    globals: Option<&'a HashMap<Vec<u8>, Token>>,
    locals: HashMap<Vec<u8>, Token>,
    /// the previous statement's key
    key: Option<Token>,
    stop: bool,
    out: Reading,
}

fn variable<'t>(
    locals: &'t HashMap<Vec<u8>, Token>,
    globals: Option<&'t HashMap<Vec<u8>, Token>>,
    name: &[u8],
) -> Option<&'t Token> {
    locals.get(name).or_else(|| globals.and_then(|g| g.get(name)))
}

fn token_of(lex: &Lexer<'_>) -> Token {
    Token { id: lex.kind, text: lex.text.to_vec(), quoted: lex.quoted, unevaluated: false }
}

fn valid_name(name: &[u8]) -> bool {
    name.first().is_some_and(u8::is_ascii_alphabetic)
        && name.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_')
}

impl Reader<'_> {
    /// the location the reader's messages end in (2.x on: CReader::GetFileLocationDescription)
    fn location(&self) -> Vec<u8> {
        format!(" file: {} line: {}", self.name, self.lex.line).into_bytes()
    }

    fn log(&mut self, message: Vec<u8>) {
        let mut message = message;
        if self.profile.located {
            message.push(b' ');
            message.extend(self.location());
        }
        self.out.log.push(message);
    }

    fn bug(&mut self, kind: &'static str, message: impl Into<Vec<u8>>) {
        self.out.bugs.push(Bug { kind, line: self.lex.line, message: message.into() });
    }

    /// CReader::ParseAdvancedStatementWithVariables: the value of a token starting with `@`, which
    /// the lexer has just read: a variable's value, or inline math (2.x on) evaluated
    fn advanced(&mut self, t: Token) -> Token {
        // `@\[` is a plain word here: it becomes `@[` only in a scripted trigger's or effect's
        // text, once its parameters are put in
        if t.text.starts_with(b"@[") && self.profile.math && !t.quoted {
            let expr: Vec<u8> = if t.text.last() == Some(&b']') {
                t.text[2..t.text.len() - 1].to_vec()
            } else {
                // the rest of the math, raw, to its ']' (CTextLexer::ReadUntilCharacter)
                match self.lex.read_until(b']') {
                    Some(rest) => [&t.text[2..], rest].concat(),
                    None => {
                        self.bug(
                            "math_at_end",
                            b"inline math is not closed before the end of the file: the game reads past it",
                        );
                        self.stop = true;
                        return Token::new(id::NUMBER, b"0");
                    }
                }
            };
            if let Some(profile) = &self.profile.math_profile {
                let location = self.location();
                let (locals, globals) = (&self.locals, self.globals);
                let r = math::evaluate(
                    &expr,
                    profile,
                    &|name| variable(locals, globals, name).map(|v| (v.text.clone(), v.id)),
                    &location,
                );
                // (the math's messages end in the location already)
                self.out.log.extend(r.messages);
                return match r.outcome {
                    math::Outcome::Crash(_) => {
                        self.bug(
                            "math_crash",
                            b"inline math the game's process dies on (an integer division fault)",
                        );
                        self.stop = true;
                        Token::new(id::NUMBER, b"0")
                    }
                    math::Outcome::Empty => t,
                    math::Outcome::Failed => Token::new(id::NUMBER, b"0"),
                    math::Outcome::Value { text, .. } => Token::new(id::RESULT, &text),
                };
            }
            let text = [&b"@["[..], &expr, b"]"].concat();
            return Token { id: Some(id::RESULT), text, quoted: false, unevaluated: true };
        }
        // a quoted "@x" is not a variable (it is read as the string it is)
        if t.quoted {
            return t;
        }
        match variable(&self.locals, self.globals, t.text.get(1..).unwrap_or(b"")) {
            Some(v) => Token { id: v.id, text: v.text.clone(), quoted: v.quoted, unevaluated: false },
            None => t,
        }
    }

    /// a variable definition, the lexer at its name (`@x`)
    fn register(&mut self) {
        if self.profile.v1_variables {
            self.register_v1();
            return;
        }
        // 2.x on: CReader::RegisterVariableInList
        let name = self.lex.text.get(1..).unwrap_or(b"").to_vec();
        self.out.variables.push(self.lex.text.to_vec());
        if !valid_name(&name) {
            self.log(
                [
                    &b"Invalid variable name ["[..],
                    &name,
                    b"]. Variable names must start with a letter and only contain letters, numbers, or under scores.",
                ]
                .concat(),
            );
            return;
        }
        if self.locals.contains_key(&name) {
            self.log([&b"Variable name "[..], &name, b" is already taken."].concat());
            self.lex.next();
            self.lex.next();
            return;
        }
        if self.lex.next() == 0 || self.lex.kind != Some(id::EQUALS) {
            self.lex.next();
            return;
        }
        self.lex.peek();
        let peeked = token_of(&self.lex);
        self.lex.next();
        let value = if peeked.text.first() == Some(&b'@') {
            let t = token_of(&self.lex);
            let value = self.advanced(t);
            let message = [&b"@"[..], &name, b" is defined from an @ value: the game skips the token after it"]
                .concat();
            self.bug("variable_value_eats", message);
            self.lex.next();
            value
        } else {
            token_of(&self.lex)
        };
        self.locals.insert(name, value);
    }

    /// 1.x: CReader::RegisterVariable. The name is in the list once its `=` is read, before its
    /// value; a value starting with `@` is first read as a definition of that name, then resolved.
    /// (A chain of such values is followed with a stack rather than by recursion.)
    fn register_v1(&mut self) {
        let mut pending: Vec<(Vec<u8>, Token)> = Vec::new();
        loop {
            let name = self.lex.text.get(1..).unwrap_or(b"").to_vec();
            self.out.variables.push(self.lex.text.to_vec());
            if self.locals.contains_key(&name) {
                self.log([&b"Variable name "[..], &name, b" is already taken. "].concat());
                break;
            }
            if self.lex.next() == 0 || self.lex.kind != Some(id::EQUALS) {
                break;
            }
            self.locals.insert(name.clone(), Token::new(0, b""));
            if self.lex.next() == 0 {
                break;
            }
            let value = token_of(&self.lex);
            if value.text.first() != Some(&b'@') {
                self.locals.insert(name, value);
                break;
            }
            pending.push((name, value));
        }
        while let Some((name, value)) = pending.pop() {
            let value = self.advanced(value);
            self.locals.insert(name, value);
        }
    }

    /// CReader::ReadSimpleStatement: the next statement (the caller has peeked: it is not `}` and
    /// not the end), or `None` when there was nothing more to read
    fn simple(&mut self) -> Option<Statement> {
        let mut stmt = Statement::default();
        if self.lex.next() == 0 {
            return None;
        }
        while self.lex.text.first() == Some(&b'@') {
            self.register();
            if self.stop {
                return None;
            }
            if self.lex.next() == 0 {
                // the statement is the previous one's key again (or, if there was none, the
                // reader's first, empty token). (A file of only variables, as in
                // common/scripted_variables, is read by another reader.)
                if self.key.is_some() {
                    self.bug(
                        "stale_key",
                        b"a variable definition at the end: the game reads the previous key again",
                    );
                }
                stmt.key = self.key.clone().unwrap_or_else(|| Token::new(0, b""));
                stmt.next = Some(token_of(&self.lex));
                return Some(stmt);
            }
        }
        let key = token_of(&self.lex);
        self.key = Some(key.clone());
        stmt.key = key;
        if self.lex.next() == 0 {
            stmt.next = Some(token_of(&self.lex));
            return Some(stmt);
        }
        if self.profile.is_operator(self.lex.kind) && !self.lex.quoted {
            stmt.op = Some(token_of(&self.lex));
            let kind = self.lex.peek();
            if kind == Some(id::CLOSE) && !self.lex.quoted {
                // the value is a '}' token, and the '}' is left for the block
                stmt.value = Some(if self.profile.close_is_number {
                    Token::new(id::NUMBER, b"4")
                } else {
                    Token::new(id::CLOSE, b"}")
                });
            } else {
                self.lex.next();
                let mut value = token_of(&self.lex);
                if value.text.first() == Some(&b'@') {
                    value = self.advanced(value);
                }
                stmt.value = Some(value);
            }
        } else {
            stmt.next = Some(token_of(&self.lex));
        }
        Some(stmt)
    }

    /// `reader:block(t)`: the statements from here to a `}` or the end, the `}` read.
    pub fn block(&mut self) -> Vec<Statement> {
        self.blocks()
    }

    /// The line the lexer is at.
    pub fn line(&self) -> i64 {
        self.lex.line
    }

    /// A message for the log, with the location as the version writes it.
    pub fn message(&mut self, message: impl Into<Vec<u8>>) {
        self.log(message.into());
    }

    /// The value of a variable (name without `@`): this text's, then [`Options::globals`].
    pub fn variable(&self, name: &[u8]) -> Option<&Token> {
        variable(&self.locals, self.globals, name)
    }

    /// CPersistent::Read: the statements to a `}` or the end, every block read into its statement.
    /// (With a stack rather than by recursion: any depth.)
    fn blocks(&mut self) -> Vec<Statement> {
        // the statements of the open blocks, outermost first
        let mut open: Vec<Vec<Statement>> = vec![Vec::new()];
        'blocks: loop {
            while !self.stop {
                let kind = self.lex.peek();
                if kind == Some(id::EOF) || (kind == Some(id::CLOSE) && !self.lex.quoted) {
                    break;
                }
                let Some(stmt) = self.simple() else { break };
                if self.stop {
                    break;
                }
                if self.profile.inline_script
                    && !stmt.key.quoted
                    && stmt.key.text.eq_ignore_ascii_case(b"inline_script")
                    && stmt.op.is_some()
                {
                    self.out.inline_scripts += 1;
                    if let Some(callback) = self.inline_script {
                        callback(&stmt, self);
                    }
                    continue;
                }
                let is_open = |t: &Option<Token>| {
                    t.as_ref().is_some_and(|t| t.id == Some(id::OPEN) && !t.quoted)
                };
                let opens = is_open(&stmt.value) || (stmt.op.is_none() && is_open(&stmt.next));
                open.last_mut().expect("open").push(stmt);
                if opens {
                    open.push(Vec::new());
                    continue 'blocks;
                }
            }
            if !self.stop {
                // the '}' (or the end); a token left starting with '@' is read as more math (2.x
                // on): the math_at_end bug
                self.lex.next();
                let text = &self.lex.text;
                if self.profile.math
                    && (text.starts_with(b"@[") || text.starts_with(b"@\\["))
                    && text.last() != Some(&b']')
                {
                    self.bug(
                        "math_at_end",
                        b"inline math is the last value of the file: the game reads past its end for a ']'",
                    );
                    self.stop = true;
                }
            }
            let done = open.pop().expect("open");
            match open.last_mut() {
                Some(parent) => parent.last_mut().expect("its statement").block = Some(done),
                None => return done,
            }
        }
    }
}

/// `pdxreader.read(text, profile, options)`.
pub fn read<'a>(text: &'a [u8], profile: Profile, options: Options<'a>) -> Reading {
    let mut r = Reader {
        inline_script: options.inline_script,
        lex: Lexer::new(text, profile.lexer.clone(), options.lookup),
        profile,
        name: options.name,
        globals: options.globals,
        locals: HashMap::new(),
        key: None,
        stop: false,
        out: Reading::default(),
    };
    let statements = r.blocks();
    r.out.statements = statements;
    r.out
}

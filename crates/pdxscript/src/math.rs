//! pdxmath.lua : the game's inline math (`@[ expr ]` in script) of every Stellaris version: the
//! token the reader makes of an expression, with the same text, the same internal value and the
//! same log messages, overflows and odd corners included.
//!
//! ```
//! use pdxscript::math::{evaluate, Outcome, Profile};
//! let profile = Profile::of(Some("3.12.5")).unwrap();
//! let r = evaluate(b"x * 2 + 1", &profile, &|name| (name == b"x").then(|| (b"4".to_vec(), None)), b"");
//! assert!(matches!(r.outcome, Outcome::Value { ref text, .. } if text == b"9"));
//! ```
//!
//! `expr` is the expression as the reader puts it together (CReader::ParseAdvancedStatement-
//! WithVariables): the token's text after `@[` (without a final `]` when the token ends in one),
//! followed, when it does not, by what `ReadUntilCharacter(']')` read after the token.
//!
//! The lookup resolves the scripted variables (`@x = 4` makes `x`): the value token's text and id
//! as the reader holds them. Without an id the lexer's rule decides whether the value is a NUMBER.
//!
//! Every rule here was measured: the game's own functions (NMathParser::SolveExpression
//! <CFixedPoint>, CToken::CToken(CFixedPoint const&), the statement reader) were run in an emulator
//! on random expressions and compared (the Lua library's `tools/oracle_mathfuzz.lua`).

use crate::lexer::{cstr, id, numeric_bytes};
use crate::version;

/// 2.x computes in 32-bit thousandths, 3.x on in 64-bit hundred-thousandths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arithmetic {
    /// the 2.x operators on 32-bit values
    Int32,
    /// a product, or a quotient's dividend times the scale, wraps around 64 bits
    Wrap,
    /// the operands are split so that the scale does not overflow (4.3.3 on). The field says how a
    /// divisor of -2^63 is taken: as one below 1e10, or as a larger one.
    Split { divisor_small: bool },
}

/// How a version computes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub version: &'static str,
    pub arithmetic: Arithmetic,
    /// `%` is a valid character and the remainder operator (3.x on); before, it is logged and
    /// dropped: `7 % 3` is 73
    pub percent: bool,
    /// what "Variable %s is not a number." names: the variable (2.x) or its value
    pub names_variable: bool,
    pub for_version: Option<String>,
    pub uncertain: bool,
}

const VERSIONS: [&str; 5] = ["1.0.0", "2.3.0", "3.12.5", "4.3.3", "4.5.1"];

impl Profile {
    /// `pdxmath.profile(version)`: the math of that version, or why it has none (1.x).
    pub fn of(version: Option<&str>) -> Result<Profile, String> {
        let i = version::chosen(&VERSIONS, version);
        let uncertain = version.is_some_and(|v| version::uncertain(&VERSIONS, v));
        let arithmetic = match i {
            0 => {
                return Err(format!(
                    "no inline math in {}{}",
                    version.unwrap_or("nil"),
                    if uncertain {
                        " (uncertain: inline math appears between 1.2.5 and 2.3.0)"
                    } else {
                        ""
                    }
                ))
            }
            1 => Arithmetic::Int32,
            2 => Arithmetic::Wrap,
            3 => Arithmetic::Split { divisor_small: true },
            _ => Arithmetic::Split { divisor_small: false },
        };
        Ok(Profile {
            version: VERSIONS[i],
            arithmetic,
            percent: i >= 2,
            names_variable: i == 1,
            for_version: version.map(str::to_string),
            uncertain,
        })
    }

    fn scale(&self) -> i64 {
        match self.arithmetic {
            Arithmetic::Int32 => 1000,
            _ => 100_000,
        }
    }
}

// the arithmetic ------------------------------------------------------------------------------

const SCALE: i64 = 100_000;
/// what a division by zero gives: 42949.67295
const FFFFFFFF: i64 = 0xFFFF_FFFF;
/// floor(sqrt(2^63)): products of two smaller ones fit
const SQRT_LIMIT: i64 = 3_037_000_499;
/// floor(2^63 / 100000): a * 100000 fits
const DIV_LIMIT: i64 = 92_233_720_368_547;
const SMALL_DIVISOR: i64 = 10_000_000_000;

/// the game's process dies (SIGFPE): why
type Crash = &'static str;

/// signed a / b truncated (idiv): b = 0 and -2^63 / -1 fault, as idiv does
fn divmod(a: i64, b: i64) -> Result<(i64, i64), Crash> {
    if b == 0 {
        return Err("integer division by zero");
    }
    if a == i64::MIN && b == -1 {
        return Err("integer division overflow (-2^63 / -1)");
    }
    Ok((a / b, a % b))
}

fn div(a: i64, b: i64) -> Result<i64, Crash> {
    divmod(a, b).map(|r| r.0)
}

/// strtod on a number's text (an optional `-` and digits and dots): the longest prefix that is a
/// decimal number (`1.2.3` is 1.2), 0 when there is none
fn strtod(text: &[u8]) -> f64 {
    let negative = text.first() == Some(&b'-');
    let s = &text[negative as usize..];
    let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
    let int = digits(s);
    let frac = if s.get(int) == Some(&b'.') { digits(&s[int + 1..]) } else { 0 };
    if int == 0 && frac == 0 {
        return 0.0;
    }
    let end = if frac > 0 { int + 1 + frac } else { int };
    // ASCII digits and a dot
    let v: f64 = std::str::from_utf8(&s[..end]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0);
    if negative {
        -v
    } else {
        v
    }
}

/// the double nearest x in single precision (ties to even)
fn fround(x: f64) -> f64 {
    x as f32 as f64
}

/// a literal: strtod, to single precision, times the scale and plus 0.5 in single precision,
/// floored when the number is negative, truncated to an integer of `bits` bits (the most negative
/// one when it does not fit: cvttss2si's "integer indefinite")
// (`!(f >= 0.0)`: a NaN is floored too)
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn literal_value(text: &[u8], profile: &Profile) -> i64 {
    let f = fround(strtod(text));
    let mut x = fround(fround(f * profile.scale() as f64) + 0.5);
    if !(f >= 0.0) {
        x = x.floor();
    }
    let int32 = profile.arithmetic == Arithmetic::Int32;
    let limit = if int32 { 2147483648.0 } else { 9223372036854775808.0 };
    if x.is_nan() || x >= limit || x < -limit {
        return if int32 { i32::MIN as i64 } else { i64::MIN };
    }
    x.trunc() as i64
}

#[derive(Clone, Copy)]
enum Binary {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

fn apply(profile: &Profile, op: Binary, a: i64, b: i64) -> Result<i64, Crash> {
    if profile.arithmetic == Arithmetic::Int32 {
        let (x, y) = (a as i32, b as i32);
        let r = match op {
            Binary::Add => x.wrapping_add(y),
            Binary::Sub => x.wrapping_sub(y),
            // the product in 64 bits, divided by 1000, the low 32 bits kept
            Binary::Mul => (a * b / 1000) as i32,
            // b = 0 gives -1 (-0.001)
            Binary::Div => {
                if y == 0 {
                    -1
                } else {
                    (a * 1000 / b) as i32
                }
            }
            // '%' is not an operator here: the scan drops it
            Binary::Mod => x,
        };
        return Ok(r as i64);
    }
    Ok(match op {
        Binary::Add => a.wrapping_add(b),
        Binary::Sub => a.wrapping_sub(b),
        Binary::Mod => divmod(a, b)?.1,
        Binary::Mul => match profile.arithmetic {
            Arithmetic::Split { .. } => {
                let within = |v: i64| (-SQRT_LIMIT..=SQRT_LIMIT).contains(&v);
                if within(a) && within(b) {
                    div(a * b, SCALE)?
                } else {
                    // the larger (signed) one is split into q * 100000 + r
                    let (big, small) = if a < b { (b, a) } else { (a, b) };
                    let (q, r) = divmod(big, SCALE)?;
                    div(r.wrapping_mul(small), SCALE)?.wrapping_add(q.wrapping_mul(small))
                }
            }
            _ => div(a.wrapping_mul(b), SCALE)?,
        },
        Binary::Div => match profile.arithmetic {
            Arithmetic::Split { divisor_small } => {
                if b == 0 {
                    FFFFFFFF
                } else if (-DIV_LIMIT..=DIV_LIMIT).contains(&a) {
                    div(a.wrapping_mul(SCALE), b)?
                } else {
                    let small = if b == i64::MIN {
                        divisor_small
                    } else {
                        b.wrapping_abs() < SMALL_DIVISOR
                    };
                    if small {
                        let q = div(a, SCALE)?;
                        let x = q.wrapping_mul(SCALE);
                        let (quot, rem) = divmod(x, b)?;
                        let r = a.wrapping_sub(x);
                        let t1 = div(rem.wrapping_mul(SCALE), b)?;
                        let t2 = div(r.wrapping_mul(SCALE), b)?;
                        t1.wrapping_add(quot.wrapping_mul(SCALE)).wrapping_add(t2)
                    } else {
                        div(a, div(b, SCALE)?)?
                    }
                }
            }
            _ => {
                if b == 0 || a == i64::MIN || a == i64::MIN + 1 || a == i64::MAX {
                    FFFFFFFF
                } else {
                    div(a.wrapping_mul(SCALE), b)?
                }
            }
        },
    })
}

fn absolute(profile: &Profile, a: i64) -> i64 {
    if profile.arithmetic == Arithmetic::Int32 {
        (a as i32).wrapping_abs() as i64
    } else {
        a.wrapping_abs()
    }
}

/// The text of the token of a value (`CToken::CToken(CFixedPoint const&)`): `3`, `3.5`,
/// `-0.00001` (3.x on: up to five decimals, trailing zeros dropped); `3.000`, `-0.001` (2.x).
pub fn text(raw: i64, profile: &Profile) -> Vec<u8> {
    if profile.arithmetic == Arithmetic::Int32 {
        let q = raw / 1000;
        let r = raw - q * 1000;
        return if r >= 0 {
            format!("{q}.{r:03}")
        } else if raw >= -999 {
            format!("-{q}.{:03}", -r)
        } else {
            format!("{q}.{:03}", -r)
        }
        .into_bytes();
    }
    let (q, r) = (raw / SCALE, raw % SCALE);
    let mut out = String::new();
    if raw < 0 {
        out.push('-');
    }
    out.push_str(&q.unsigned_abs().to_string());
    if r != 0 {
        out.push('.');
        out.push_str(format!("{:05}", r.unsigned_abs()).trim_end_matches('0'));
    }
    out.into_bytes()
}

/// `pdxmath.literal(text, profile)`: the value a number's text makes.
pub fn literal(text: &[u8], profile: &Profile) -> i64 {
    literal_value(text, profile)
}

// SolveExpression -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Num,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    LParen,
    RParen,
    AbsOpen,
    AbsClose,
}

fn precedence(k: Kind) -> u8 {
    match k {
        Kind::Add | Kind::Sub => 2,
        Kind::Mul | Kind::Div | Kind::Mod => 3,
        _ => 0,
    }
}

/// SolveExpression's own scan. A number is an optional `-` and the digits and dots after it; a `-`
/// that no digit or dot follows also swallows the byte after it, and any other byte is skipped.
/// `|` opens an absolute value unless the innermost open one was opened at the same parenthesis
/// depth (it closes it then; at a deeper one it is ignored); the depth is a byte.
fn scan(s: &[u8], profile: &Profile) -> Vec<(Kind, i64)> {
    let mut tokens: Vec<(Kind, i64)> = Vec::new();
    let mut depth: u8 = 0;
    let mut opened: Vec<u8> = Vec::new();
    let n = s.len();
    let mut i = 0;
    while i < n {
        let c = s[i];
        let after_value = matches!(tokens.last(), Some((Kind::Num | Kind::RParen | Kind::AbsClose, _)));
        match c {
            b'%' if profile.percent => tokens.push((Kind::Mod, 0)),
            b'(' => {
                tokens.push((Kind::LParen, 0));
                depth = depth.wrapping_add(1);
            }
            b')' => {
                tokens.push((Kind::RParen, 0));
                depth = depth.wrapping_sub(1);
            }
            b'*' => tokens.push((Kind::Mul, 0)),
            b'+' => tokens.push((Kind::Add, 0)),
            b'/' => tokens.push((Kind::Div, 0)),
            b'|' => match opened.last() {
                Some(&top) if top >= depth => {
                    if top == depth {
                        tokens.push((Kind::AbsClose, 0));
                        opened.pop();
                    }
                }
                _ => {
                    tokens.push((Kind::AbsOpen, 0));
                    opened.push(depth);
                }
            },
            b'-' if after_value => tokens.push((Kind::Sub, 0)),
            _ => {
                let from = i;
                if c == b'-' {
                    i += 1;
                }
                if i < n {
                    let mut k = i;
                    while k < n && (s[k].is_ascii_digit() || s[k] == b'.') {
                        k += 1;
                    }
                    if k > i {
                        let start = if c == b'-' { from } else { i };
                        tokens.push((Kind::Num, literal_value(&s[start..k], profile)));
                        i = k - 1;
                    }
                }
            }
        }
        i += 1;
    }
    tokens
}

/// The shunting-yard and the evaluation of its output, as the game does them: left associative,
/// `*` `/` `%` before `+` `-`. A `)` pops operators to the matching `(` (or all of them), a closing
/// `|` to its opening one, which becomes the absolute value; what is left on the stack at the end
/// goes to the output. Evaluated: an absolute value needs one value, anything else two (a left-over
/// `(` just drops the top value). The result is the one value left.
fn run(tokens: &[(Kind, i64)], profile: &Profile) -> Result<Option<i64>, Crash> {
    let mut stack: Vec<(Kind, i64)> = Vec::new();
    let mut out: Vec<(Kind, i64)> = Vec::new();
    for &t in tokens {
        match t.0 {
            Kind::Num => out.push(t),
            Kind::Add | Kind::Sub | Kind::Mul | Kind::Div | Kind::Mod => {
                while let Some(&top) = stack.last() {
                    if precedence(top.0) < precedence(t.0) {
                        break;
                    }
                    out.push(top);
                    stack.pop();
                }
                stack.push(t);
            }
            Kind::LParen | Kind::AbsOpen => stack.push(t),
            Kind::RParen => {
                while let Some(top) = stack.pop() {
                    if top.0 == Kind::LParen {
                        break;
                    }
                    out.push(top);
                }
            }
            Kind::AbsClose => {
                while let Some(top) = stack.pop() {
                    out.push(top);
                    if top.0 == Kind::AbsOpen {
                        break;
                    }
                }
            }
        }
    }
    out.extend(stack.into_iter().rev());
    let mut values: Vec<i64> = Vec::new();
    for (k, v) in out {
        match k {
            Kind::Num => values.push(v),
            Kind::AbsOpen => {
                let Some(top) = values.last_mut() else { return Ok(None) };
                *top = absolute(profile, *top);
            }
            _ => {
                if values.len() < 2 {
                    return Ok(None);
                }
                let b = values.pop().unwrap_or(0);
                let op = match k {
                    Kind::Add => Binary::Add,
                    Kind::Sub => Binary::Sub,
                    Kind::Mul => Binary::Mul,
                    Kind::Div => Binary::Div,
                    Kind::Mod => Binary::Mod,
                    _ => continue,
                };
                let a = values.last_mut().expect("two values");
                *a = apply(profile, op, *a, b)?;
            }
        }
    }
    Ok((values.len() == 1).then(|| values[0]))
}

/// `pdxmath.solve`: SolveExpression on the expression the reader made (variables substituted,
/// blanks and invalid characters gone). `Ok(None)`: it gives no value. `Err`: the game's process
/// would die there (a division fault in `%` or `/`), and why.
pub fn solve(s: &[u8], profile: &Profile) -> Result<Option<i64>, &'static str> {
    run(&scan(s, profile), profile)
}

// the reader's layer ------------------------------------------------------------------------------

/// the bytes IsValidCharacter accepts: digits, `( ) * + - . / |` and, from 3.x, `%`
fn valid(c: u8, profile: &Profile) -> bool {
    c.is_ascii_digit()
        || matches!(c, b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'|')
        || (c == b'%' && profile.percent)
}

/// A scripted variable: its value token's text, and its id when known.
pub type Variable = (Vec<u8>, Option<u32>);

/// `pdxmath.substitute`: the expression the reader hands to SolveExpression, and what it logs. A
/// name (a letter, then letters, digits, `_`) is replaced by its variable's value when that is a
/// NUMBER, by `0` when it is something else, and by nothing when there is no such variable. Valid
/// characters stay, blanks go, anything else goes with a message. `location` is what the game
/// appends (`" file: common/x.txt line: 3"`).
pub fn substitute(
    expr: &[u8],
    profile: &Profile,
    lookup: &dyn Fn(&[u8]) -> Option<Variable>,
    location: &[u8],
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut out = Vec::new();
    let mut messages = Vec::new();
    let message = |parts: &[&[u8]]| parts.concat();
    let n = expr.len();
    let mut i = 0;
    while i < n {
        let c = expr[i];
        if c.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && (expr[j].is_ascii_alphanumeric() || expr[j] == b'_') {
                j += 1;
            }
            let name = &expr[i..j];
            match lookup(name) {
                Some((value, known)) => {
                    let kind = known.unwrap_or_else(|| {
                        let number = !value.is_empty()
                            && (value[0].is_ascii_digit() || value[0] == b'-' || numeric_bytes(&value));
                        if number {
                            id::NUMBER
                        } else {
                            id::STRING
                        }
                    });
                    if kind == id::NUMBER {
                        out.extend_from_slice(cstr(&value));
                    } else {
                        let named = if profile.names_variable { name } else { cstr(&value) };
                        messages.push(message(&[b"Variable ", named, b" is not a number. ", location]));
                        out.push(b'0');
                    }
                }
                None => messages.push(message(&[b"unknown variable [", name, b"]. ", location])),
            }
            i = j;
        } else {
            if valid(c, profile) {
                out.push(c);
            } else if !matches!(c, 9..=13 | 32) {
                messages.push(message(&[
                    b"Invalid character '",
                    &[c],
                    b"' in advanced statement at ",
                    location,
                ]));
            }
            i += 1;
        }
    }
    // the expression is passed on as a C string
    out.truncate(cstr(&out).len());
    (out, messages)
}

/// What the reader makes of `@[ expr ]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// a value: its text and the CFixedPoint's integer (token id 13)
    Value { text: Vec<u8>, raw: i64 },
    /// SolveExpression rejects it: `"0"`, token id 12
    Failed,
    /// an empty expression (`@[]`): the reader keeps the token as it is
    Empty,
    /// the game's process would die (an integer division fault)
    Crash(&'static str),
}

#[derive(Clone, Debug)]
pub struct Evaluation {
    pub outcome: Outcome,
    /// the messages the game logs, in order
    pub messages: Vec<Vec<u8>>,
}

/// `pdxmath.evaluate`: the token the reader makes of `@[ expr ]`.
pub fn evaluate(
    expr: &[u8],
    profile: &Profile,
    lookup: &dyn Fn(&[u8]) -> Option<Variable>,
    location: &[u8],
) -> Evaluation {
    if expr.is_empty() {
        return Evaluation { outcome: Outcome::Empty, messages: Vec::new() };
    }
    let (s, mut messages) = substitute(expr, profile, lookup, location);
    let outcome = match solve(&s, profile) {
        Err(why) => Outcome::Crash(why),
        Ok(None) => {
            messages.push([&b"Failed to parse advanced statement at "[..], location].concat());
            Outcome::Failed
        }
        Ok(Some(raw)) => Outcome::Value { text: text(raw, profile), raw },
    };
    Evaluation { outcome, messages }
}

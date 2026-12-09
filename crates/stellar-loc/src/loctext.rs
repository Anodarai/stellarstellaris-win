//! A localisation text with the values the game fills in at run time (`$NAME$`, `$NAME|format$`),
//! for windows whose texts the game formats (CLocalizationString's variables). The result keeps
//! the colour codes (`§X … §!`) and icons (`£name£`) that the renderer splits into spans. Port of
//! `sim/render/lua/render/loctext.lua`.
//!
//! ```
//! use stellar_loc::loctext::{number, Value};
//! assert_eq!(number(&Value::Number(1234.5), "Y1"), "§Y1234.5§!");
//! assert_eq!(number(&Value::Number(0.3), "Y%"), "§Y30%§!");
//! ```
//!
//! A format [I: the game's own rules read from the texts' uses, not from its formatter's code]:
//! an upper-case letter colours the value (§X); `%` shows it times 100 with a % sign; a digit
//! is the number of decimals; `*` shortens it with K and M (the top bar's); `+` writes the sign
//! and colours it, green above 0, red below; `=` is ignored. A value that is a string is put in
//! as it is (coloured if the format says so).

use std::collections::HashMap;

use crate::luastr::{first_digit, first_upper, fmt_fixed, fmt_int, is_alnum, num2str, text};
use crate::Localisation;

/// A value a text takes.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Text(String),
    Bool(bool),
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Number(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Text(v.to_string())
    }
}

/// A number without a given number of decimals: whole numbers as integers, else at most two
/// decimals without trailing zeros.
fn plain(v: f64, decimals: Option<usize>) -> String {
    if let Some(d) = decimals {
        return fmt_fixed(v, d);
    }
    if v == v.floor() {
        return fmt_int(v);
    }
    let mut s = fmt_fixed(v, 2);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

/// The K/M short form (one decimal, cut not rounded: the top bar's).
fn short(v: f64, decimals: Option<usize>) -> String {
    let a = v.abs();
    let s = if v < 0.0 { "-" } else { "" };
    if a >= 1e6 {
        format!("{s}{}M", fmt_fixed((a / 1e5).floor() / 10.0, 1))
    } else if a >= 1e3 {
        format!("{s}{}K", fmt_fixed((a / 1e2).floor() / 10.0, 1))
    } else {
        format!("{s}{}", plain(a, decimals))
    }
}

/// A value in a format (`text.number(v, spec)`).
pub fn number(v: &Value, spec: &str) -> String {
    text(number_bytes(v, spec.as_bytes()))
}

fn number_bytes(v: &Value, spec: &[u8]) -> Vec<u8> {
    let mut colour = first_upper(spec);
    let s: String = match v {
        Value::Text(t) => t.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            let mut n = *n;
            let percent = spec.contains(&b'%');
            if percent {
                n *= 100.0;
            }
            let decimals = first_digit(spec);
            let mut s = if spec.contains(&b'*') { short(n, decimals) } else { plain(n, decimals) };
            if percent {
                s.push('%');
            }
            if spec.contains(&b'+') {
                if n > 0.0 {
                    s.insert(0, '+');
                }
                colour = colour.or(if n > 0.0 {
                    Some(b'G')
                } else if n < 0.0 {
                    Some(b'R')
                } else {
                    None
                });
            }
            s
        }
    };
    match colour {
        Some(c) => {
            let mut out = "§".as_bytes().to_vec();
            out.push(c);
            out.extend_from_slice(s.as_bytes());
            out.extend_from_slice("§!".as_bytes());
            out
        }
        None => s.into_bytes(),
    }
}

/// The text of `key` (or `key` itself as the text) with its `$NAME$` references: the vars'
/// values, else other keys' texts; unknown names stay as written (`text.format(loc, key, vars)`).
pub fn format(loc: Option<&Localisation>, key: &str, vars: &HashMap<String, Value>) -> String {
    text(format_bytes(loc, key.as_bytes(), &mut |name| vars.get(name).cloned(), 0))
}

/// [`format`] on bytes, with each variable looked up when the text names it (`vars[name]`, once
/// per `$NAME$`, as the Lua's gsub did): a caller that keeps the variables elsewhere (a Lua table)
/// converts only the ones a text uses.
pub fn format_with(loc: Option<&Localisation>, key: &[u8], vars: &mut dyn FnMut(&str) -> Option<Value>) -> Vec<u8> {
    format_bytes(loc, key, vars, 0)
}

fn format_bytes(loc: Option<&Localisation>, key: &[u8], vars: &mut dyn FnMut(&str) -> Option<Value>, depth: usize) -> Vec<u8> {
    let raw: &[u8] = std::str::from_utf8(key)
        .ok()
        .and_then(|k| loc.and_then(|l| l.raw_bytes(k)))
        .unwrap_or(key);
    // gsub("%$([%w_%.]+)|?([^%$]*)%$", ...)
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'$' {
            let mut j = i + 1;
            while j < raw.len() && (is_alnum(raw[j]) || raw[j] == b'_' || raw[j] == b'.') {
                j += 1;
            }
            if j > i + 1 {
                let name = &raw[i + 1..j];
                let spec_start = if j < raw.len() && raw[j] == b'|' { j + 1 } else { j };
                if let Some(end) = raw[spec_start..].iter().position(|&b| b == b'$').map(|p| spec_start + p) {
                    let spec = &raw[spec_start..end];
                    let name_s = String::from_utf8_lossy(name);
                    let replaced = if let Some(v) = vars(name_s.as_ref()) {
                        Some(number_bytes(&v, spec))
                    } else if depth < 8 && loc.is_some_and(|l| l.has(&name_s)) {
                        let inner = format_bytes(loc, name, vars, depth + 1);
                        Some(match first_upper(spec) {
                            Some(c) => {
                                let mut o = "§".as_bytes().to_vec();
                                o.push(c);
                                o.extend(inner);
                                o.extend_from_slice("§!".as_bytes());
                                o
                            }
                            None => inner,
                        })
                    } else {
                        None
                    };
                    match replaced {
                        Some(r) => out.extend(r),
                        None => out.extend_from_slice(&raw[i..=end]),
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

/// `tostring` of a value, as the formats put a non-number in.
pub fn to_text(v: &Value) -> String {
    match v {
        Value::Number(n) => num2str(*n),
        Value::Text(t) => t.clone(),
        Value::Bool(b) => b.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let n = |v: f64, s: &str| number(&Value::Number(v), s);
        assert_eq!(n(1234.5, "Y1"), "§Y1234.5§!");
        assert_eq!(n(0.3, "Y%"), "§Y30%§!");
        assert_eq!(n(1.25, ""), "1.25");
        assert_eq!(n(1.5, ""), "1.5");
        assert_eq!(n(3.0, ""), "3");
        assert_eq!(n(2.0, "+"), "§G+2§!");
        assert_eq!(n(-2.0, "+"), "§R-2§!");
        assert_eq!(n(0.0, "+"), "0");
        assert_eq!(n(1_234_567.0, "*"), "1.2M");
        assert_eq!(n(-1_999.0, "*"), "-1.9K");
        assert_eq!(number(&Value::Text("x".into()), "Y"), "§Yx§!");
    }

    #[test]
    fn formats() {
        let mut loc = Localisation::new();
        loc.read_text(" FEE:0 \"Market Fee: $VALUE|Y%$ of $THING$\"\n THING:0 \"§Hgoods§!\"\n", false);
        let mut vars = HashMap::new();
        vars.insert("VALUE".to_string(), Value::Number(0.3));
        assert_eq!(format(Some(&loc), "FEE", &vars), "Market Fee: §Y30%§! of §Hgoods§!");
        assert_eq!(format(Some(&loc), "$UNKNOWN$ text", &vars), "$UNKNOWN$ text");
    }
}

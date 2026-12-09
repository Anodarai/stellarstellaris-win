//! Scripted triggers, effects and values are templates (`CMetaScriptTemplate`): the game reads the
//! text of a definition once, and for a call it rewrites that text with the call's arguments and
//! parses the result. The rewriting, in order:
//!
//! 1. parameter blocks: `[[NAME] content ]` becomes its content when the call gives NAME, and
//!    `[[!NAME] content ]` when it does not; otherwise the block is removed, newlines and all, so
//!    the lines after it move up (the game's line numbers are those of the rewritten text);
//! 2. arguments: `$NAME$` becomes the argument and `$NAME|default$` the default when the call does
//!    not give NAME;
//! 3. escapes: `\[`, `\]`, `\|` and `\$` become `[`, `]`, `|` and `$`.
//!
//! As the game does it (4.5.2: `CMetaScriptTemplate::Read`, `ParseForMacrosArguments`,
//! `ProcessSourceForMacros`, `ParseForArguments`, `GenerateSource`), which is not quite what the
//! syntax suggests:
//!
//! - The text it keeps is the definition's tokens written out again: comments are gone and inline
//!   math (`@[ ]`) is already evaluated, so brackets in those do nothing. Brackets in quoted
//!   strings count.
//! - Any `[` that does not follow a backslash starts a block, not only `[[`. Its name is the text
//!   from two characters after it to the next `]`, and the block ends at the `]` after that one.
//!   So `log = "AI [This.GetName] in [GetYear]"` loses `[This.GetName] in [GetYear]` (a block named
//!   "his.GetName", which no call gives); vanilla writes `\[` in such strings.
//! - Blocks do not nest: a block ends at the first `]` after its name, and the next block is looked
//!   for after it. A block without its closing `]` ends the search ("Invalid macro entry" in the
//!   game's log).
//! - `$` pair up in order, whatever is between them.
//!
//! Inline scripts are not templates: the game only replaces `$NAME$` with each parameter in their
//! text ([`crate::expand`]).

use std::collections::HashMap;
use std::ops::Range;

use crate::is_space;

/// One parameter block of a template: the bytes from its `[` (`first`) to its closing `]` (`last`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamBlock {
    pub first: usize,
    pub last: usize,
    pub name: Vec<u8>,
    pub negated: bool,
    /// where the content is in [`Template::text`]
    pub content: Range<usize>,
}

/// A definition's text as the game keeps it (comments blanked) and its parameter blocks
/// (`source.template`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub text: Vec<u8>,
    pub blocks: Vec<ParamBlock>,
}

/// The position of the first `c` at or after `i` that does not follow a backslash.
fn find_unescaped(text: &[u8], c: u8, mut i: usize) -> Option<usize> {
    loop {
        let j = i + text.get(i..)?.iter().position(|&x| x == c)?;
        if j == 0 || text[j - 1] != b'\\' {
            return Some(j);
        }
        i = j + 1;
    }
}

/// The text with its comments blanked (newlines kept, so positions and lines do not change), and
/// the spans (first and last byte) of its quoted strings and of its inline math.
fn scan(text: &[u8]) -> (Vec<u8>, Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let mut out = text.to_vec();
    let (mut strings, mut maths) = (Vec::new(), Vec::new());
    let n = text.len();
    let mut i = 0;
    while let Some(j) = text.get(i..).and_then(|t| t.iter().position(|&c| matches!(c, b'"' | b'#' | b'@'))) {
        let j = i + j;
        match text[j] {
            b'"' => {
                let mut k = j + 1;
                while k < n {
                    match text[k] {
                        b'\\' => k += 2,
                        b'"' => break,
                        _ => k += 1,
                    }
                }
                strings.push((j, k));
                i = k + 1;
            }
            b'#' => {
                let end = text[j..].iter().position(|&c| c == b'\n').map_or(n, |k| j + k);
                out[j..end].fill(b' ');
                i = end;
            }
            _ if text.get(j + 1) == Some(&b'[') => {
                let k = text[j..].iter().position(|&c| c == b']').map_or(n - 1, |k| j + k);
                maths.push((j, k));
                i = k + 1;
            }
            _ => i = j + 1,
        }
    }
    (out, strings, maths)
}

impl Template {
    /// `source.template(text)`.
    pub fn new(text: &[u8]) -> Template {
        let (text, strings, maths) = scan(text);
        // where blocks are looked for: the text without its inline math
        let blanked;
        let view: &[u8] = if maths.is_empty() {
            &text
        } else {
            let mut v = text.clone();
            for &(first, last) in &maths {
                for c in &mut v[first..=last] {
                    if *c != b'\n' {
                        *c = b' ';
                    }
                }
            }
            blanked = v;
            &blanked
        };
        let mut blocks = Vec::new();
        let (mut i, mut s) = (0, 0);
        while let Some(open) = find_unescaped(view, b'[', i) {
            let Some(header) = find_unescaped(view, b']', open + 1) else { break };
            let Some(close) = find_unescaped(view, b']', header + 1) else { break };
            while strings.get(s).is_some_and(|&(_, last)| last < open) {
                s += 1;
            }
            let mut name: &[u8] = text.get(open + 2..header).unwrap_or_default();
            let mut negated = false;
            if strings.get(s).is_some_and(|&(first, _)| first < open) {
                // in a string, as it is: `!` as the name's second byte
                if name.get(1) == Some(&b'!') {
                    name = name.get(3..).unwrap_or_default();
                    negated = true;
                }
            } else if text.get(open + 1) == Some(&b'[') {
                // in the tokens `[[`, `!` and `NAME]`, written out as `[[ ! NAME]`
                let trim = |t: &'_ [u8]| t.iter().position(|&c| !is_space(c)).unwrap_or(t.len());
                let after = &name[trim(name)..];
                if let Some(rest) = after.strip_prefix(b"!") {
                    name = &rest[trim(rest)..];
                    negated = true;
                }
            }
            blocks.push(ParamBlock { first: open, last: close, name: name.to_vec(), negated, content: header + 1..close });
            i = close + 1;
        }
        Template { text, blocks }
    }

    /// `source.generate(template, params)`: the template rewritten for a call with these arguments
    /// (name -> text), as the game parses it.
    pub fn generate(&self, params: &HashMap<&[u8], &[u8]>) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.text.len());
        let mut i = 0;
        for b in &self.blocks {
            out.extend_from_slice(&self.text[i..b.first]);
            if params.contains_key(b.name.as_slice()) != b.negated {
                out.extend_from_slice(&self.text[b.content.clone()]);
            }
            i = b.last + 1;
        }
        out.extend_from_slice(&self.text[i..]);
        unescape_template(substitute(out, params))
    }

    /// The text with the markers of its parameter blocks blanked (their content kept, lines
    /// unchanged): a template may interleave them with braces (`[[P] x = { ]`, Gigastructures),
    /// which only reads as script once the blocks are resolved; with the markers blanked, its
    /// definitions can be found.
    pub(crate) fn blank_markers(&self) -> Vec<u8> {
        let mut out = self.text.clone();
        for b in &self.blocks {
            // `[ ... ]` of the header, then the closing `]`
            out[b.first..b.content.start].fill(b' ');
            out[b.last] = b' ';
        }
        out
    }
}

/// `source.generate` from a list of arguments (a later one of a name wins).
pub fn generate<K: AsRef<[u8]>, V: AsRef<[u8]>>(template: &Template, args: &[(K, V)]) -> Vec<u8> {
    template.generate(&args.iter().map(|(k, v)| (k.as_ref(), v.as_ref())).collect())
}

/// `$NAME$` and `$NAME|default$` in text, from params; without an argument or a default they stay
/// as written.
fn substitute(text: Vec<u8>, params: &HashMap<&[u8], &[u8]>) -> Vec<u8> {
    if !text.contains(&b'$') {
        return text;
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while let Some(a) = find_unescaped(&text, b'$', i) {
        let Some(b) = find_unescaped(&text, b'$', a + 1) else { break };
        let bar = find_unescaped(&text, b'|', a + 1).filter(|&bar| bar <= b);
        let value = params
            .get(&text[a + 1..bar.unwrap_or(b)])
            .copied()
            .or_else(|| bar.map(|bar| &text[bar + 1..b]));
        out.extend_from_slice(&text[i..a]);
        out.extend_from_slice(value.unwrap_or(&text[a..=b]));
        i = b + 1;
    }
    out.extend_from_slice(&text[i..]);
    out
}

/// `gsub("\\([%[%]|%$])", "%1")`
fn unescape_template(text: Vec<u8>) -> Vec<u8> {
    if !text.contains(&b'\\') {
        return text;
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' && matches!(text.get(i + 1), Some(b'[' | b']' | b'|' | b'$')) {
            i += 1;
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, args: &[(&str, &str)]) -> String {
        String::from_utf8(generate(&Template::new(text.as_bytes()), args)).unwrap()
    }

    #[test]
    fn blocks_arguments_and_escapes() {
        assert_eq!(run("a [[P] x = $P$ ]b", &[("P", "1")]), "a  x = 1 b");
        assert_eq!(run("a [[P] x = $P$ ]b", &[]), "a b");
        assert_eq!(run("a [[!P] x ]b", &[]), "a  x b");
        assert_eq!(run("$A|2$ $B$ \\$x\\$ \\[y\\]", &[]), "2 $B$ $x$ [y]");
        assert_eq!(run("log = \"in [GetYear]\" # [[X]", &[]).trim_end(), "log = \"in [GetYear]\"");
        assert_eq!(run("x = @[ a ] [[P] y ]", &[("P", "")]), "x = @[ a ]  y ");
    }

    #[test]
    fn markers_blanked() {
        let t = Template::new(b"a = {\n[[P] x = { ]\n} }");
        assert_eq!(t.blank_markers(), b"a = {\n     x = {  \n} }");
    }
}

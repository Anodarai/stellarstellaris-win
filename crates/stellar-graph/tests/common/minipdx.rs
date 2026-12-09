//! A minimal Paradox script reader for the tests (words, quoted strings, operators, blocks,
//! comments): enough for the small texts the tests write. The real parser is crates/pdxscript.

use stellar_graph::script::{Item, Value};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Open,
    Close,
    Op(String),
    Word(String),
}

fn lex(text: &str) -> Vec<Tok> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'{' {
            out.push(Tok::Open);
            i += 1;
        } else if c == b'}' {
            out.push(Tok::Close);
            i += 1;
        } else if c == b'"' {
            let s = i + 1;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            out.push(Tok::Word(text[s..i.min(b.len())].to_string()));
            i += 1;
        } else if matches!(c, b'=' | b'<' | b'>' | b'!' | b'?') {
            let s = i;
            i += 1;
            if i < b.len() && b[i] == b'=' {
                i += 1;
            }
            out.push(Tok::Op(text[s..i].to_string()));
        } else {
            let s = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'{' | b'}' | b'=' | b'<' | b'>' | b'"' | b'#')
            {
                if b[i] == b'!' || b[i] == b'?' {
                    if i + 1 < b.len() && b[i + 1] == b'=' {
                        break;
                    }
                }
                i += 1;
            }
            out.push(Tok::Word(text[s..i].to_string()));
        }
    }
    out
}

fn block(t: &[Tok], i: &mut usize) -> Vec<Item> {
    let mut items = Vec::new();
    while *i < t.len() {
        match &t[*i] {
            Tok::Close => {
                *i += 1;
                return items;
            }
            Tok::Open => {
                *i += 1;
                items.push(Item::Block(block(t, i)));
            }
            Tok::Op(_) => *i += 1,
            Tok::Word(w) => {
                if let Some(Tok::Op(op)) = t.get(*i + 1) {
                    let key = w.clone();
                    let op = op.clone();
                    *i += 2;
                    let value = match t.get(*i) {
                        Some(Tok::Open) => {
                            *i += 1;
                            Value::Block(block(t, i))
                        }
                        Some(Tok::Word(v)) => {
                            *i += 1;
                            Value::Text(v.clone())
                        }
                        _ => Value::Text(String::new()),
                    };
                    items.push(Item::Pair { key, op, value });
                } else {
                    items.push(Item::Word(w.clone()));
                    *i += 1;
                }
            }
        }
    }
    items
}

/// the entries of a file
pub fn parse(text: &str) -> Vec<Item> {
    let t = lex(text);
    let mut i = 0;
    block(&t, &mut i)
}

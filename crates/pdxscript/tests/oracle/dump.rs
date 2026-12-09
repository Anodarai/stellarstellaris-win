//! The Rust side of the oracle: the same dumps as dump.lua.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

use pdxscript::ast::{self, Math, Node, NodeKind, ValueType};
use pdxscript::{lexer, math, reader, versions, Block, Entry, Token, Value};

pub fn s(out: &mut Vec<u8>, x: &[u8]) {
    write!(out, "{}:", x.len()).unwrap();
    out.extend_from_slice(x);
}

fn opt_s(out: &mut Vec<u8>, x: Option<&[u8]>) {
    match x {
        Some(x) => s(out, x),
        None => out.extend_from_slice(b"nil"),
    }
}

fn b(x: bool) -> u8 {
    x as u8
}

fn opt<T: std::fmt::Display>(x: Option<T>) -> String {
    x.map_or_else(|| "nil".to_string(), |v| v.to_string())
}

/// a double's bits, as LuaJIT prints a uint64_t
fn num(x: Option<f64>) -> String {
    x.map_or_else(|| "nil".to_string(), |v| format!("{}ULL", v.to_bits()))
}

fn words(word: &[u8]) -> Option<u32> {
    Some(match word {
        b"yes" => 100,
        b"no" => 101,
        b"inline_script" => 200,
        b"name" => 12,
        b"a" => 15,
        b"if" => 300,
        b"limit" => 3,
        b"shut" => 4,
        b"x_op" => 1,
        b"x_gt" => 467,
        b"@x" => 400,
        _ => return None,
    })
}

fn lookup(with: bool) -> Option<lexer::Lookup<'static>> {
    static WORDS: &(dyn Fn(&[u8]) -> Option<u32> + Sync) = &words;
    with.then_some(WORDS as lexer::Lookup<'static>)
}

// the tree ------------------------------------------------------------------------------------------

pub fn tree_block(out: &mut Vec<u8>, block: Block<'_>, lines: bool) {
    out.push(b'{');
    if lines {
        write!(out, "{},{}", block.line(), opt(block.last())).unwrap();
    }
    out.push(b',');
    opt_s(out, block.tag());
    let tok = |out: &mut Vec<u8>, t: Token<'_>| {
        out.extend_from_slice(if t.quoted { b" q" } else { b" u" });
        s(out, t.text);
        if lines {
            write!(out, "@{}", t.line).unwrap();
        }
    };
    for e in block {
        match e {
            Entry::Statement(st) => {
                out.extend_from_slice(b"\nS");
                if lines {
                    write!(out, "{}", st.line).unwrap();
                }
                write!(out, " {}", st.op.as_str()).unwrap();
                tok(out, st.key);
                match st.value {
                    Value::Token(t) => tok(out, t),
                    Value::Block(v) => tree_block(out, v, lines),
                }
            }
            Entry::Token(t) => {
                out.extend_from_slice(b"\nT");
                tok(out, t);
            }
            Entry::Condition(c) => {
                write!(out, "\nC{}", b(c.negated)).unwrap();
                s(out, c.param);
                tree_block(out, c.body, lines);
            }
            Entry::Block(v) => {
                out.extend_from_slice(b"\nB");
                tree_block(out, v, lines);
            }
        }
    }
    out.extend_from_slice(b"\n}");
}

/// (dump, written text); the error alone
pub fn parse(text: &[u8], name: &str) -> (Vec<u8>, Vec<u8>) {
    match pdxscript::parse(text, name) {
        Err(e) => ([&b"E "[..], &e.message].concat(), Vec::new()),
        Ok(doc) => {
            let mut out = Vec::new();
            tree_block(&mut out, doc.root(), true);
            for w in doc.warnings() {
                write!(out, "\nW {} {} {} ", w.kind, w.line, w.col).unwrap();
                s(&mut out, &w.message);
            }
            (out, doc.write())
        }
    }
}

// the lexer ------------------------------------------------------------------------------------------

pub fn tokenize(text: &[u8], version: Option<&str>, with_lookup: bool, read_math: bool) -> Vec<u8> {
    let calls = lexer::tokenize(text, lexer::Profile::of(version), lookup(with_lookup), read_math);
    let mut out = Vec::new();
    for c in &calls.calls {
        write!(out, "{} {} {} ", c.rc, opt(c.kind), b(c.quoted)).unwrap();
        s(&mut out, &c.text);
        write!(out, " {} {} {} {} {} {} ", c.size, c.line, c.pos, c.last, b(c.ungot), c.at).unwrap();
        opt_s(&mut out, c.key.as_deref());
        write!(out, " {} ", opt(c.fallback)).unwrap();
        opt_s(&mut out, c.math.as_ref().map(|m| m.0.as_slice()));
        writeln!(out, " {}", opt(c.math.as_ref().map(|m| m.1))).unwrap();
    }
    out.extend_from_slice(b"error ");
    opt_s(&mut out, calls.error.as_deref().map(str::as_bytes));
    let warnings: Vec<String> = calls.warnings.iter().map(|w| w.to_string()).collect();
    write!(out, "\nwarnings {}\nlong {}", warnings.join(","), calls.long_tokens).unwrap();
    out
}

// the reader ------------------------------------------------------------------------------------------

fn rtok(out: &mut Vec<u8>, t: Option<&reader::Token>) {
    match t {
        None => out.extend_from_slice(b" -"),
        Some(t) => {
            write!(out, " {}{}{}", opt(t.id), b(t.quoted), b(t.unevaluated)).unwrap();
            s(out, &t.text);
        }
    }
}

fn rblock(out: &mut Vec<u8>, block: &[reader::Statement]) {
    for st in block {
        out.extend_from_slice(b"\nR");
        rtok(out, Some(&st.key));
        rtok(out, st.op.as_ref());
        rtok(out, st.value.as_ref());
        rtok(out, st.next.as_ref());
        if let Some(inner) = &st.block {
            out.extend_from_slice(b" {");
            rblock(out, inner);
            out.extend_from_slice(b"\n}");
        }
    }
}

pub fn read(
    text: &[u8],
    version: Option<&str>,
    name: &str,
    with_lookup: bool,
    with_globals: bool,
    with_callback: bool,
) -> Vec<u8> {
    let globals: HashMap<Vec<u8>, reader::Token> = [("g", "7"), ("text", "abc"), ("@x", "1")]
        .into_iter()
        .map(|(k, v)| {
            let t = reader::Token { id: None, text: v.into(), quoted: false, unevaluated: false };
            (k.into(), t)
        })
        .collect();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let record = calls.clone();
    // the inline_script callback: records the statement, and reads its block when it opens one
    let callback = move |st: &reader::Statement, r: &mut reader::Reader<'_>| {
        let mut out = Vec::new();
        write!(out, "\nI {}", r.line()).unwrap();
        rtok(&mut out, Some(&st.key));
        rtok(&mut out, st.value.as_ref());
        record.borrow_mut().extend_from_slice(&out);
        if st.value.as_ref().is_some_and(|v| v.id == Some(lexer::id::OPEN) && !v.quoted) {
            let block = r.block();
            rblock(&mut record.borrow_mut(), &block);
        }
        write!(record.borrow_mut(), "\ne {}", r.line()).unwrap();
    };
    let r = reader::read(
        text,
        reader::Profile::of(version),
        reader::Options {
            name,
            lookup: lookup(with_lookup),
            globals: with_globals.then_some(&globals),
            inline_script: with_callback.then_some(&callback as &reader::InlineScript),
        },
    );
    let mut out = Vec::new();
    rblock(&mut out, &r.statements);
    for v in &r.variables {
        out.extend_from_slice(b"\nV ");
        s(&mut out, v);
    }
    for m in &r.log {
        out.extend_from_slice(b"\nL ");
        s(&mut out, m);
    }
    for bug in &r.bugs {
        write!(out, "\nG {} {} ", bug.kind, bug.line).unwrap();
        s(&mut out, &bug.message);
    }
    write!(out, "\ninline {}", r.inline_scripts).unwrap();
    out.extend_from_slice(&calls.borrow());
    out
}

// the ast ------------------------------------------------------------------------------------------

fn math_expr(out: &mut Vec<u8>, e: Option<&Math>) {
    match e {
        None => out.push(b'-'),
        Some(Math::Neg(x)) => {
            out.extend_from_slice(b"(neg ");
            math_expr(out, Some(x));
            out.push(b')');
        }
        Some(Math::Abs(x)) => {
            out.extend_from_slice(b"(abs ");
            math_expr(out, Some(x));
            out.push(b')');
        }
        Some(Math::Binary { op, left, right }) => {
            write!(out, "({} ", *op as char).unwrap();
            math_expr(out, Some(left));
            out.push(b' ');
            math_expr(out, Some(right));
            out.push(b')');
        }
        Some(Math::Name { name, text }) => {
            out.extend_from_slice(b"name ");
            s(out, name);
            s(out, text);
        }
        Some(Math::Number { value, text }) => {
            write!(out, "number {}", num(*value)).unwrap();
            s(out, text);
        }
    }
}

fn node(out: &mut Vec<u8>, n: &Node) {
    let kind = match n.kind {
        NodeKind::Statement { .. } => "statement",
        NodeKind::Value(_) => "value",
        NodeKind::Block { .. } => "block",
        NodeKind::Condition { .. } => "condition",
        NodeKind::Error { .. } => "error",
    };
    write!(out, "\n{kind} {} {}", n.from + 1, n.to).unwrap();
    match &n.kind {
        NodeKind::Statement { key, op, value, variable, missing_operator } => {
            write!(out, " {}{}{}", opt(*op), b(*variable), b(*missing_operator)).unwrap();
            node(out, key);
            match value {
                Some(v) => node(out, v),
                None => out.extend_from_slice(b"\n-"),
            }
        }
        NodeKind::Value(v) => {
            write!(out, " {} {}", v.token, v.kind.name()).unwrap();
            match &v.kind {
                ValueType::String(x) | ValueType::Variable(x) => {
                    out.push(b' ');
                    s(out, x);
                }
                ValueType::Number { value, integer } => {
                    write!(out, " {}{}", num(*value), b(*integer)).unwrap();
                }
                ValueType::Bool(x) => write!(out, " {}", b(*x)).unwrap(),
                ValueType::Scope(links) => {
                    for l in links {
                        out.extend_from_slice(b" [");
                        opt_s(out, l.prefix.as_deref());
                        out.push(b',');
                        s(out, &l.name);
                        write!(out, ",{}]", b(l.nullable)).unwrap();
                    }
                }
                ValueType::Parameter(params) => {
                    for p in params {
                        out.push(b' ');
                        s(out, p);
                    }
                }
                ValueType::Math { source, expression } => {
                    out.push(b' ');
                    s(out, source);
                    out.push(b' ');
                    opt_s(out, expression.as_ref().err().map(Vec::as_slice));
                    out.push(b' ');
                    math_expr(out, expression.as_ref().ok());
                }
                ValueType::Date | ValueType::Word | ValueType::Punct => {}
            }
        }
        NodeKind::Block { open, close, tag, entries } => {
            write!(out, " {open} {} {}", opt(*close), opt(*tag)).unwrap();
            for e in entries {
                node(out, e);
            }
            out.extend_from_slice(b"\nend");
        }
        NodeKind::Condition { open, name, negated, entries, close } => {
            write!(out, " {open} ").unwrap();
            s(out, name);
            write!(out, "{} {}", b(*negated), opt(*close)).unwrap();
            for e in entries {
                node(out, e);
            }
            out.extend_from_slice(b"\nend");
        }
        NodeKind::Error { token, message } => {
            write!(out, " {token} ").unwrap();
            s(out, message.as_bytes());
        }
    }
}

pub fn ast(text: &[u8], version: Option<&str>, name: &str, with_lookup: bool) -> Vec<u8> {
    let options =
        ast::Options { name, version, lookup: lookup(with_lookup), semantic: true };
    let a = ast::parse(text, &options);
    let mut out = Vec::new();
    for t in &a.tokens {
        writeln!(
            out,
            "t {} {} {} {} {} {}",
            t.kind.name(),
            t.from + 1,
            t.to,
            t.line,
            t.col,
            t.from - t.lead_from
        )
        .unwrap();
    }
    write!(out, "trailing {} eof {}", a.trailing().len(), a.eof_line).unwrap();
    for e in &a.entries {
        node(&mut out, e);
    }
    let mut lines: Vec<Vec<u8>> = a
        .diagnostics
        .iter()
        .map(|d| {
            let mut l = Vec::new();
            write!(
                l,
                "D {} {} {} {} {} ",
                opt(d.line),
                opt(d.col),
                d.severity.name(),
                d.code,
                opt(d.offset)
            )
            .unwrap();
            s(&mut l, &d.message);
            l
        })
        .collect();
    lines.sort();
    for l in lines {
        out.push(b'\n');
        out.extend(l);
    }
    write!(out, "\nprint {}\ntree\n", b(a.print() == text)).unwrap();
    let tree = a.tree();
    tree_block(&mut out, tree.root(), true);
    let r = versions::requirements(&a);
    write!(out, "\nused {}\nbest {}", r.used, r.best.join(",")).unwrap();
    for c in &r.coverage {
        write!(out, "\ncov {} {} {}", c.version, c.known, num(Some(c.share))).unwrap();
    }
    for c in &r.constraints {
        out.extend_from_slice(b"\ncon ");
        s(&mut out, &c.keyword);
        write!(out, " {} {} {} {}", c.first, c.last, c.line, c.versions.join(",")).unwrap();
    }
    out
}

// the math ------------------------------------------------------------------------------------------

fn variables(name: &[u8]) -> Option<math::Variable> {
    let v: (&str, Option<u32>) = match name {
        b"x" => ("4", None),
        b"y" => ("abc", None),
        b"z" => ("-2.5", None),
        b"big" => ("92233720368547", None),
        b"low" => ("-9223372036854775808", None),
        b"empty" => ("", None),
        b"dash" => ("-", None),
        b"dots" => ("1.2.3", None),
        b"nul" => ("5\0z", None),
        b"huge" => ("99999999999999999999", None),
        b"idy" => ("abc", Some(12)),
        b"idx" => ("5", Some(15)),
        _ => return None,
    };
    Some((v.0.into(), v.1))
}

pub fn math(expr: &[u8], version: Option<&str>, location: &[u8]) -> Vec<u8> {
    let profile = match math::Profile::of(version) {
        Ok(p) => p,
        Err(why) => return format!("none {why}").into_bytes(),
    };
    let r = math::evaluate(expr, &profile, &variables, location);
    #[allow(clippy::type_complexity)]
    let (text, raw, id, crash): (Option<&[u8]>, Option<i64>, Option<u32>, Option<&str>) =
        match &r.outcome {
            math::Outcome::Value { text, raw } => (Some(text), Some(*raw), Some(13), None),
            math::Outcome::Failed => (Some(b"0"), None, Some(12), None),
            math::Outcome::Empty => (None, None, None, None),
            math::Outcome::Crash(why) => (None, None, None, Some(why)),
        };
    let mut out = b"text ".to_vec();
    opt_s(&mut out, text);
    write!(out, "\nraw {}\nid {}\ncrash {}", opt(raw), opt(id), opt(crash)).unwrap();
    for m in &r.messages {
        out.extend_from_slice(b"\nL ");
        s(&mut out, m);
    }
    write!(out, "\nliteral {}", math::literal(expr, &profile)).unwrap();
    out
}

// the profiles ------------------------------------------------------------------------------------

pub fn profiles(version: Option<&str>) -> Vec<u8> {
    let l = lexer::Profile::of(version);
    let r = reader::Profile::of(version);
    let mut out = format!(
        "lexer {} {} {} {} {} {} {} {}\nreader {} {} {} {} {} {} {} {}",
        l.version,
        b(l.comparisons),
        if l.bang_token { "token" } else { "comment" },
        if l.nul_ends { "ends" } else { "kept" },
        b(l.read_math),
        b(l.long_overflow),
        b(l.not_keyword),
        b(l.uncertain),
        r.version,
        if r.v1_variables { "v1" } else { "list" },
        b(r.located),
        b(r.math),
        b(r.inline_script),
        if r.close_is_number { "number" } else { "close" },
        b(r.uncertain),
        b(r.math_profile.is_some()),
    );
    match math::Profile::of(version) {
        Ok(m) => {
            let (arithmetic, divisor) = match m.arithmetic {
                math::Arithmetic::Int32 => ("int32", "nil"),
                math::Arithmetic::Wrap => ("wrap", "nil"),
                math::Arithmetic::Split { divisor_small: true } => ("split", "small"),
                math::Arithmetic::Split { divisor_small: false } => ("split", "large"),
            };
            out += &format!(
                "\nmath {} {} {} {} {} {}",
                m.version,
                arithmetic,
                divisor,
                b(m.percent),
                if m.names_variable { "name" } else { "value" },
                b(m.uncertain)
            );
        }
        Err(why) => out += &format!("\nmath none {why}"),
    }
    out.into_bytes()
}

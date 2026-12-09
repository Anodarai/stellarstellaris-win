//! `pdxscript.write`: a block (a tree, or any block in it) as script, one entry per line, indented
//! with tabs. Parsing the text gives the same tree (but for the lines, the comments and the
//! warnings). A block of bare values only is written on one line: `{ a b }`.
//!
//! (The game's own save layout is `engine/savegame.lua`'s writer, which is not this one.)

use crate::tree::{
    Block, Op, RawEntry, BLOCK, CONDITION, KEY_QUOTED, NEGATED, STATEMENT, TOKEN, VALUE_BLOCK,
    VALUE_QUOTED,
};

fn push_token(out: &mut Vec<u8>, text: &[u8], quoted: bool) {
    if quoted {
        out.push(b'"');
        out.extend_from_slice(text);
        out.push(b'"');
    } else {
        out.extend_from_slice(text);
    }
}

fn indent(out: &mut Vec<u8>, depth: usize) {
    out.resize(out.len() + depth, b'\t');
}

/// A block being written: its entries left, and what closes it.
struct Frame<'a> {
    rest: std::slice::Iter<'a, RawEntry>,
    /// `}`, `]`, or 0 for the outermost
    close: u8,
}

/// The text of `block`, appended to `out`. (Iterative: any depth.)
pub fn write_into(block: Block<'_>, out: &mut Vec<u8>) {
    let doc = block.doc;
    let mut stack = vec![Frame { rest: block.raw_entries().iter(), close: 0 }];
    while let Some(frame) = stack.last_mut() {
        let Some(e) = frame.rest.next() else {
            let close = frame.close;
            stack.pop();
            if close != 0 {
                indent(out, stack.len() - 1);
                out.push(close);
                out.push(b'\n');
            }
            continue;
        };
        let depth = stack.len() - 1;
        indent(out, depth);
        match e.kind {
            STATEMENT => {
                push_token(out, doc.slice(e.key), e.flags & KEY_QUOTED != 0);
                out.push(b' ');
                out.extend_from_slice(Op::from_code(e.op).as_str().as_bytes());
                out.push(b' ');
                if e.flags & VALUE_BLOCK == 0 {
                    push_token(out, doc.slice(e.a), e.flags & VALUE_QUOTED != 0);
                    out.push(b'\n');
                    continue;
                }
            }
            TOKEN => {
                push_token(out, doc.slice(e.a), e.flags & VALUE_QUOTED != 0);
                out.push(b'\n');
                continue;
            }
            CONDITION => {
                out.extend_from_slice(b"[[");
                if e.flags & NEGATED != 0 {
                    out.push(b'!');
                }
                out.extend_from_slice(doc.slice(e.key));
                out.extend_from_slice(b"]\n");
                let inner = Block { doc, id: e.a.start };
                stack.push(Frame { rest: inner.raw_entries().iter(), close: b']' });
                continue;
            }
            _ => debug_assert_eq!(e.kind, BLOCK),
        }
        // a block: a statement's value, or one in a list
        let inner = Block { doc, id: e.a.start };
        if let Some(tag) = inner.tag() {
            out.extend_from_slice(tag);
            out.push(b' ');
        }
        let entries = inner.raw_entries();
        if entries.iter().all(|x| x.kind == TOKEN) {
            out.push(b'{');
            for x in entries {
                out.push(b' ');
                push_token(out, doc.slice(x.a), x.flags & VALUE_QUOTED != 0);
            }
            out.extend_from_slice(b" }\n");
        } else {
            out.extend_from_slice(b"{\n");
            stack.push(Frame { rest: entries.iter(), close: b'}' });
        }
    }
}

/// `pdxscript.write(block)`.
pub fn write(block: Block<'_>) -> Vec<u8> {
    // a whole file: about as long as its source
    let mut out = if block.id == block.doc.root {
        Vec::with_capacity(block.doc.text.len() + block.doc.text.len() / 4)
    } else {
        Vec::new()
    };
    write_into(block, &mut out);
    out
}

//! A parsed document as the Lua tables `pdxscript.parse` made, and Lua tables as text
//! (`pdxscript.write`). Raw Lua C API throughout: a tree is millions of small tables, and every
//! call through `mlua`'s typed layer costs more than the table itself.
//!
//! A table's hash part is sized as the Lua parser's constructors sized it (`{ key, op, value, line }`
//! four slots, a token two, three when quoted), so the tables weigh what the Lua's did; the order a
//! `pairs` visits the hash keys in can still differ from the Lua's (the Lua grew its blocks by
//! rehashing), and nothing depends on it (the comparison in `tests/script_modules.rs` checks the
//! content, the array order and the key set of every table).

use std::os::raw::{c_char, c_int};

use mlua::ffi::{self, lua_State};
use pdxscript::{Block, Document, Entries, Entry, Value};

/// The key strings, pushed once at the bottom of a build's stack frame and copied from there
/// (`lua_pushvalue` of a string needs no hashing).
const KEYS: [&str; 15] = [
    "text", "quoted", "line", "key", "op", "value", "param", "negated", "last", "type", "name", "warnings",
    "kind", "col", "message",
];
const TEXT: c_int = 0;
const QUOTED: c_int = 1;
const LINE: c_int = 2;
const KEY: c_int = 3;
const OP: c_int = 4;
const VALUE: c_int = 5;
const PARAM: c_int = 6;
const NEGATED: c_int = 7;
const LAST: c_int = 8;
const TYPE: c_int = 9;
const NAME: c_int = 10;
const WARNINGS: c_int = 11;
const KIND: c_int = 12;
const COL: c_int = 13;
const MESSAGE: c_int = 14;
/// The eight operators' strings follow the keys, in `Op` order (`Op as u8 - 1`).
const OPS: [&str; 8] = ["=", "==", "!=", "<", ">", "<=", ">=", "?="];

/// The deepest block nesting a tree is built for (the Lua stack holds one table per level; the
/// Lua parser's own limit is its stack, far lower than this in practice).
const MAX_DEPTH: usize = 7000;

pub(crate) unsafe fn push_bytes(l: *mut lua_State, b: &[u8]) {
    ffi::lua_pushlstring(l, b.as_ptr() as *const c_char, b.len());
}

struct Build {
    l: *mut lua_State,
    /// the stack index of the first key string
    base: c_int,
}

impl Build {
    #[inline]
    unsafe fn key(&self, k: c_int) {
        ffi::lua_pushvalue(self.l, self.base + k);
    }

    /// `t[k] = number`, `t` on top.
    #[inline]
    unsafe fn num(&self, k: c_int, n: u32) {
        self.key(k);
        ffi::lua_pushnumber(self.l, n as f64);
        ffi::lua_rawset(self.l, -3);
    }

    #[inline]
    unsafe fn bytes(&self, k: c_int, b: &[u8]) {
        self.key(k);
        push_bytes(self.l, b);
        ffi::lua_rawset(self.l, -3);
    }

    #[inline]
    unsafe fn truth(&self, k: c_int) {
        self.key(k);
        ffi::lua_pushboolean(self.l, 1);
        ffi::lua_rawset(self.l, -3);
    }

    /// `{ text = .., [quoted = true,] line = .. }` pushed.
    unsafe fn token(&self, text: &[u8], quoted: bool, line: u32) {
        ffi::lua_createtable(self.l, 0, if quoted { 3 } else { 2 });
        self.bytes(TEXT, text);
        if quoted {
            self.truth(QUOTED);
        }
        self.num(LINE, line);
    }

    /// A block's table pushed, sized for its entries: `{ [type = tag,] line = .., last = .. }`.
    /// (A statement's typed value has `type` first, a typed block in a list `line` first.)
    unsafe fn block(&self, b: Block<'_>, in_list: bool) {
        let tag = b.tag();
        ffi::lua_createtable(self.l, b.len() as c_int, 1 + tag.is_some() as c_int + b.last().is_some() as c_int);
        if let (Some(tag), false) = (tag, in_list) {
            self.bytes(TYPE, tag);
        }
        self.num(LINE, b.line());
        if let (Some(tag), true) = (tag, in_list) {
            self.bytes(TYPE, tag);
        }
        if let Some(last) = b.last() {
            self.num(LAST, last);
        }
    }

    /// `{ param = .., [negated = true,] line = .., last = .. }` of a condition, sized for its entries.
    unsafe fn condition(&self, c: &pdxscript::Condition<'_>) {
        ffi::lua_createtable(self.l, c.body.len() as c_int, 4);
        self.bytes(PARAM, c.param);
        if c.negated {
            self.truth(NEGATED);
        }
        self.num(LINE, c.body.line());
        if let Some(last) = c.body.last() {
            self.num(LAST, last);
        }
    }
}

struct Frame<'a> {
    entries: Entries<'a>,
    /// the entries stored so far
    n: c_int,
}

/// Pushes the tree of `doc` (a table: its entries, `line = 1`, `name`, `warnings`), leaving
/// nothing else on the stack. `Err` when the nesting is deeper than [`MAX_DEPTH`] (the stack is
/// then as it was, plus a nil).
pub(crate) unsafe fn push_document(l: *mut lua_State, doc: &Document, name: &str) -> Result<(), String> {
    let top = ffi::lua_gettop(l);
    ffi::lua_checkstack(l, 64);
    for k in KEYS {
        push_bytes(l, k.as_bytes());
    }
    for o in OPS {
        push_bytes(l, o.as_bytes());
    }
    let b = Build { l, base: top + 1 };
    let ops = top + 1 + KEYS.len() as c_int;
    let root = doc.root();
    let warnings = doc.warnings();
    ffi::lua_createtable(l, root.len() as c_int, 3);
    b.num(LINE, 1);
    b.bytes(NAME, name.as_bytes());
    b.key(WARNINGS);
    ffi::lua_createtable(l, warnings.len() as c_int, 0);
    for (i, w) in warnings.iter().enumerate() {
        ffi::lua_createtable(l, 0, 4);
        b.bytes(KIND, w.kind.as_bytes());
        b.num(LINE, w.line);
        b.num(COL, w.col);
        b.bytes(MESSAGE, &w.message);
        ffi::lua_rawseti(l, -2, i as ffi::lua_Integer + 1);
    }
    ffi::lua_rawset(l, -3);
    let root_index = ffi::lua_gettop(l);

    let mut frames = vec![Frame { entries: root.iter(), n: 0 }];
    let mut result = Ok(());
    loop {
        let depth = frames.len();
        let Some(f) = frames.last_mut() else { break };
        let table = root_index + depth as c_int - 1;
        let Some(entry) = f.entries.next() else {
            frames.pop();
            if !frames.is_empty() {
                // the finished block is the top: drop it, the parent holds it
                ffi::lua_settop(l, table - 1);
            }
            continue;
        };
        f.n += 1;
        let n = f.n as ffi::lua_Integer;
        let mut descend = None;
        match entry {
            Entry::Token(t) => {
                b.token(t.text, t.quoted, t.line);
                ffi::lua_rawseti(l, table, n);
            }
            Entry::Block(inner) => {
                b.block(inner, true);
                ffi::lua_pushvalue(l, -1);
                ffi::lua_rawseti(l, table, n);
                descend = Some(inner);
            }
            Entry::Condition(c) => {
                b.condition(&c);
                ffi::lua_pushvalue(l, -1);
                ffi::lua_rawseti(l, table, n);
                descend = Some(c.body);
            }
            Entry::Statement(s) => {
                // the block of a statement's value first, so that the statement can hold it
                if let Value::Block(inner) = s.value {
                    b.block(inner, false);
                    descend = Some(inner);
                }
                ffi::lua_createtable(l, 0, 4);
                b.key(KEY);
                b.token(s.key.text, s.key.quoted, s.key.line);
                ffi::lua_rawset(l, -3);
                b.key(OP);
                ffi::lua_pushvalue(l, ops + s.op as c_int - 1);
                ffi::lua_rawset(l, -3);
                b.key(VALUE);
                match s.value {
                    Value::Token(t) => b.token(t.text, t.quoted, t.line),
                    // the block, one below the statement and the key
                    Value::Block(_) => ffi::lua_pushvalue(l, -3),
                }
                ffi::lua_rawset(l, -3);
                b.num(LINE, s.line);
                ffi::lua_rawseti(l, table, n);
            }
        }
        match descend {
            Some(inner) => {
                if frames.len() >= MAX_DEPTH || ffi::lua_checkstack(l, 16) == 0 {
                    result = Err(format!("{name}: blocks nested deeper than {MAX_DEPTH}"));
                    break;
                }
                frames.push(Frame { entries: inner.iter(), n: 0 });
            }
            None => {}
        }
    }
    if result.is_ok() {
        // the tree replaces the keys, whatever the stack holds above
        ffi::lua_pushvalue(l, root_index);
        ffi::lua_settop(l, top + 1 + KEYS.len() as c_int + OPS.len() as c_int + 1);
        ffi::lua_replace(l, top + 1);
        ffi::lua_settop(l, top + 1);
    } else {
        ffi::lua_settop(l, top);
        ffi::lua_pushnil(l);
    }
    result
}

// ---------------------------------------------------------------------------------------------
// write

/// What can go wrong writing a Lua table as script: the table is not a tree.
#[derive(Debug)]
pub(crate) struct WriteError(pub String);

/// `lua_gettable` with a key already pushed: replaces the key with `t[key]`.
#[inline]
unsafe fn get(l: *mut lua_State, table: c_int, key: &std::ffi::CStr) {
    ffi::lua_getfield(l, table, key.as_ptr());
}

/// Whether the value on top is neither `nil` nor `false` (Lua's truth).
#[inline]
unsafe fn truthy(l: *mut lua_State, index: c_int) -> bool {
    ffi::lua_toboolean(l, index) != 0
}

/// The text of the string or number at `index`, as the Lua concatenation turns it into one;
/// anything else is the error `..` raises.
unsafe fn concat_bytes<'a>(l: *mut lua_State, index: c_int, what: &str) -> Result<&'a [u8], WriteError> {
    match ffi::lua_type(l, index) {
        ffi::LUA_TSTRING | ffi::LUA_TNUMBER => {
            // a number is converted in place (the value at `index` becomes a string): the caller
            // pushed a copy
            let mut len = 0usize;
            let p = ffi::lua_tolstring(l, index, &mut len);
            Ok(std::slice::from_raw_parts(p as *const u8, len))
        }
        t => Err(WriteError(format!(
            "pdxscript.write: attempt to concatenate {what} ({})",
            std::ffi::CStr::from_ptr(ffi::lua_typename(l, t)).to_string_lossy()
        ))),
    }
}

/// The frame of a block being written.
struct Open {
    /// the table's stack index
    table: c_int,
    next: usize,
    len: usize,
    /// `}`, `]`, or 0 for the outermost
    close: u8,
    /// the stack's top to restore when the block closes: below the block's entry (a statement's
    /// block sits one above its entry, which must go too, or a block of many `key = { }` children
    /// fills the Lua stack)
    base: c_int,
}

fn indent(out: &mut Vec<u8>, depth: usize) {
    out.resize(out.len() + depth, b'\t');
}

/// `token_text(t)` of the token table at `index`: its text, in quotes when `quoted`.
unsafe fn token_text(l: *mut lua_State, index: c_int, out: &mut Vec<u8>) -> Result<(), WriteError> {
    if ffi::lua_type(l, index) != ffi::LUA_TTABLE {
        // the Lua indexes it: only a table (or a value with an __index) has a text
        get(l, index, c"quoted");
        let quoted = truthy(l, -1);
        ffi::lua_settop(l, -2);
        return Err(WriteError(format!("pdxscript.write: a token is not a table (quoted: {quoted})")));
    }
    get(l, index, c"quoted");
    let quoted = truthy(l, -1);
    ffi::lua_settop(l, -2);
    get(l, index, c"text");
    let text = concat_bytes(l, -1, "a token's text");
    let text = match text {
        Ok(t) => t,
        Err(e) => {
            ffi::lua_settop(l, -2);
            return Err(e);
        }
    };
    if quoted {
        out.push(b'"');
        out.extend_from_slice(text);
        out.push(b'"');
    } else {
        out.extend_from_slice(text);
    }
    ffi::lua_settop(l, -2);
    Ok(())
}

/// `pdxscript.write(block)`: the table at `index` as script, one entry per line, indented with
/// tabs; a block of tokens only on one line. Iterative: any depth. Leaves the stack as it was.
pub(crate) unsafe fn write_block(l: *mut lua_State, index: c_int) -> Result<Vec<u8>, WriteError> {
    let top = ffi::lua_gettop(l);
    let index = if index < 0 { top + index + 1 } else { index };
    if ffi::lua_type(l, index) != ffi::LUA_TTABLE {
        return Err(WriteError(format!(
            "pdxscript.write: attempt to index a {} value",
            std::ffi::CStr::from_ptr(ffi::lua_typename(l, ffi::lua_type(l, index))).to_string_lossy()
        )));
    }
    let r = write_into(l, index);
    ffi::lua_settop(l, top);
    r
}

unsafe fn write_into(l: *mut lua_State, index: c_int) -> Result<Vec<u8>, WriteError> {
    ffi::lua_checkstack(l, 24);
    let mut out = Vec::new();
    let mut stack = vec![Open { table: index, next: 0, len: ffi::lua_objlen(l, index), close: 0, base: index - 1 }];
    while let Some(frame) = stack.last_mut() {
        if frame.next >= frame.len {
            let close = frame.close;
            let table = frame.table;
            let base = frame.base;
            stack.pop();
            if close != 0 {
                indent(&mut out, stack.len() - 1);
                out.push(close);
                out.push(b'\n');
                // the block's table was pushed for it
                debug_assert_eq!(ffi::lua_gettop(l), table);
                ffi::lua_settop(l, base);
            }
            continue;
        }
        frame.next += 1;
        let at = frame.next as ffi::lua_Integer;
        let table = frame.table;
        if stack.len() > MAX_DEPTH || ffi::lua_checkstack(l, 16) == 0 {
            return Err(WriteError("pdxscript.write: blocks nested too deeply".to_string()));
        }
        let depth = stack.len() - 1;
        indent(&mut out, depth);
        ffi::lua_pushinteger(l, at);
        ffi::lua_gettable(l, table);
        let e = ffi::lua_gettop(l);
        if ffi::lua_type(l, e) != ffi::LUA_TTABLE {
            return Err(WriteError(format!(
                "pdxscript.write: attempt to index a {} value (entry {at})",
                std::ffi::CStr::from_ptr(ffi::lua_typename(l, ffi::lua_type(l, e))).to_string_lossy()
            )));
        }
        get(l, e, c"op");
        let is_statement = truthy(l, -1);
        if is_statement {
            // key op value
            get(l, e, c"key");
            token_text(l, -1, &mut out)?;
            ffi::lua_settop(l, -2);
            out.push(b' ');
            let op = concat_bytes(l, -1, "an operator")?;
            out.extend_from_slice(op);
            out.push(b' ');
            ffi::lua_settop(l, e);
            get(l, e, c"value");
            // the value, a token or a block, is on top (index e + 1)
            if value(l, e + 1, &mut out, &mut stack)? {
                // the block's frame: close back to below the entry
                stack.last_mut().expect("the block's frame").base = e - 1;
            } else {
                ffi::lua_settop(l, e - 1);
                out.push(b'\n');
            }
            continue;
        }
        ffi::lua_settop(l, e);
        get(l, e, c"param");
        if truthy(l, -1) {
            out.extend_from_slice(b"[[");
            get(l, e, c"negated");
            if truthy(l, -1) {
                out.push(b'!');
            }
            ffi::lua_settop(l, -2);
            let param = concat_bytes(l, -1, "a parameter's name")?;
            out.extend_from_slice(param);
            out.extend_from_slice(b"]\n");
            ffi::lua_settop(l, e);
            stack.push(Open { table: e, next: 0, len: ffi::lua_objlen(l, e), close: b']', base: e - 1 });
            continue;
        }
        ffi::lua_settop(l, e);
        if !value(l, e, &mut out, &mut stack)? {
            ffi::lua_settop(l, e - 1);
            out.push(b'\n');
        }
    }
    Ok(out)
}

/// The value at `v` (the top of the stack): a token is written; a block either on one line, or
/// opened as a frame (`true`: the caller leaves the stack and the line as they are, the frame's
/// end takes `v` off and the line's end).
unsafe fn value(l: *mut lua_State, v: c_int, out: &mut Vec<u8>, stack: &mut Vec<Open>) -> Result<bool, WriteError> {
    if ffi::lua_type(l, v) != ffi::LUA_TTABLE {
        return Err(WriteError(format!(
            "pdxscript.write: attempt to index a {} value",
            std::ffi::CStr::from_ptr(ffi::lua_typename(l, ffi::lua_type(l, v))).to_string_lossy()
        )));
    }
    get(l, v, c"text");
    if truthy(l, -1) {
        ffi::lua_settop(l, -2);
        token_text(l, v, out)?;
        return Ok(false);
    }
    ffi::lua_settop(l, v);
    get(l, v, c"type");
    if truthy(l, -1) {
        let t = concat_bytes(l, -1, "a block's type")?;
        out.extend_from_slice(t);
        out.push(b' ');
    }
    ffi::lua_settop(l, v);
    let len = ffi::lua_objlen(l, v);
    // flat: every entry has a text (the Lua tests `v[i].text` for each, indexing a non-table fails)
    let mut flat = true;
    for i in 1..=len {
        ffi::lua_pushinteger(l, i as ffi::lua_Integer);
        ffi::lua_gettable(l, v);
        if ffi::lua_type(l, -1) != ffi::LUA_TTABLE {
            return Err(WriteError("pdxscript.write: a block holds a value that is not a table".to_string()));
        }
        get(l, -1, c"text");
        let has = truthy(l, -1);
        ffi::lua_settop(l, v);
        if !has {
            flat = false;
            break;
        }
    }
    if flat {
        out.push(b'{');
        for i in 1..=len {
            ffi::lua_pushinteger(l, i as ffi::lua_Integer);
            ffi::lua_gettable(l, v);
            out.push(b' ');
            token_text(l, -1, out)?;
            ffi::lua_settop(l, v);
        }
        out.extend_from_slice(b" }");
        Ok(false)
    } else {
        out.extend_from_slice(b"{\n");
        stack.push(Open { table: v, next: 0, len, close: b'}', base: v - 1 });
        Ok(true)
    }
}

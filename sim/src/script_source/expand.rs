//! `source.expand`: a block with its `inline_script` statements replaced by the entries of the
//! inline scripts, on Lua tables (see the module's design). The Lua's algorithm, entry by entry:
//! the block given is returned as it is when nothing in it is expanded, else a new block whose
//! unchanged entries are the same tables and whose changed statements are copies.

use std::os::raw::c_int;

use mlua::ffi::{self, lua_State};
use stellar_vfs::Vfs;

use super::tree::{push_bytes, write_block};

/// Inline scripts nest at most this deep (the Lua's `depth < 32`).
const DEPTH: u32 = 32;
/// Blocks nested deeper than this are an error (the Lua recursed on its stack).
const MAX_NEST: u32 = 1500;

pub(crate) struct Cx<'a> {
    pub l: *mut lua_State,
    pub vfs: &'a Vfs,
    /// the stack index of the `errors` table, or 0
    pub errors: c_int,
    /// the stack index of the `used` table, or 0
    pub used: c_int,
}

type R<T> = Result<T, String>;

#[inline]
unsafe fn field(l: *mut lua_State, index: c_int, key: &std::ffi::CStr) {
    ffi::lua_getfield(l, index, key.as_ptr());
}

/// The string or number at `index` as bytes (Lua's `tostring` of those); a nil gives "nil".
unsafe fn tostring_bytes(l: *mut lua_State, index: c_int) -> Vec<u8> {
    match ffi::lua_type(l, index) {
        ffi::LUA_TSTRING | ffi::LUA_TNUMBER => {
            ffi::lua_pushvalue(l, index);
            let mut len = 0usize;
            let p = ffi::lua_tolstring(l, -1, &mut len);
            let v = std::slice::from_raw_parts(p as *const u8, len).to_vec();
            ffi::lua_settop(l, -2);
            v
        }
        ffi::LUA_TNIL => b"nil".to_vec(),
        ffi::LUA_TBOOLEAN => {
            if ffi::lua_toboolean(l, index) != 0 { b"true".to_vec() } else { b"false".to_vec() }
        }
        t => {
            let name = std::ffi::CStr::from_ptr(ffi::lua_typename(l, t)).to_bytes().to_vec();
            [name, b": 0x".to_vec(), format!("{:08x}", ffi::lua_topointer(l, index) as usize).into_bytes()].concat()
        }
    }
}

/// The bytes of the string at `index`, when it is one (a number is not converted).
unsafe fn string_at<'a>(l: *mut lua_State, index: c_int) -> Option<&'a [u8]> {
    if ffi::lua_type(l, index) != ffi::LUA_TSTRING {
        return None;
    }
    let mut len = 0usize;
    let p = ffi::lua_tolstring(l, index, &mut len);
    Some(std::slice::from_raw_parts(p as *const u8, len))
}

#[inline]
unsafe fn is_table(l: *mut lua_State, index: c_int) -> bool {
    ffi::lua_type(l, index) == ffi::LUA_TTABLE
}

#[inline]
unsafe fn truthy(l: *mut lua_State, index: c_int) -> bool {
    ffi::lua_toboolean(l, index) != 0
}

/// Whether the entry at `e` is a statement whose key is `inline_script` (any case), at this depth.
unsafe fn is_call(l: *mut lua_State, e: c_int, depth: u32) -> bool {
    if depth >= DEPTH {
        return false;
    }
    let top = ffi::lua_gettop(l);
    let mut call = false;
    field(l, e, c"op");
    if truthy(l, -1) {
        field(l, e, c"key");
        if truthy(l, -1) {
            field(l, ffi::lua_gettop(l), c"text");
            call = string_at(l, -1).is_some_and(|t| t.eq_ignore_ascii_case(b"inline_script"));
        }
    }
    ffi::lua_settop(l, top);
    call
}

/// A table block's `n` entries are copied into the result by rawgeti, so a hole ends the copy as
/// `ipairs` does.
unsafe fn entry_count(l: *mut lua_State, block: c_int) -> usize {
    ffi::lua_objlen(l, block)
}

struct Out {
    /// the stack index of the slot holding the new block (nil until made)
    slot: c_int,
    made: bool,
    count: usize,
}

impl Out {
    /// The new block, made when the first change is found: the block's own fields, then the
    /// entries before `upto` (the 1-based entry being looked at), which were unchanged.
    unsafe fn ensure(&mut self, l: *mut lua_State, block: c_int, upto: usize, n: usize) {
        if self.made {
            return;
        }
        ffi::lua_createtable(l, n as c_int, 4);
        for (k, name) in [(c"line", "line"), (c"type", "type"), (c"name", "name"), (c"warnings", "warnings")] {
            field(l, block, k);
            if ffi::lua_type(l, -1) == ffi::LUA_TNIL {
                ffi::lua_settop(l, -2);
            } else {
                push_bytes(l, name.as_bytes());
                ffi::lua_insert(l, -2);
                ffi::lua_rawset(l, -3);
            }
        }
        for j in 1..upto {
            ffi::lua_rawgeti(l, block, j as ffi::lua_Integer);
            ffi::lua_rawseti(l, -2, j as ffi::lua_Integer);
        }
        self.count = upto - 1;
        ffi::lua_replace(l, self.slot);
        self.made = true;
    }

    /// Appends the value on top of the stack, which it pops.
    unsafe fn push(&mut self, l: *mut lua_State) {
        self.count += 1;
        ffi::lua_rawseti(l, self.slot, self.count as ffi::lua_Integer);
    }
}

/// `source.expand(fs, block, errors, depth, where, line_base, used)` for the table at `block`:
/// pushes the block (the same table) or its expansion.
pub(crate) unsafe fn expand_block(
    cx: &mut Cx<'_>,
    block: c_int,
    depth: u32,
    where_: &[u8],
    line_base: f64,
    nest: u32,
) -> R<()> {
    let l = cx.l;
    if nest > MAX_NEST {
        return Err("source.expand: blocks nested too deeply".to_string());
    }
    if ffi::lua_checkstack(l, 24) == 0 {
        return Err("source.expand: stack overflow".to_string());
    }
    ffi::lua_pushnil(l);
    let slot = ffi::lua_gettop(l);
    let n = entry_count(l, block);
    let mut out = Out { slot, made: false, count: 0 };
    for i in 1..=n {
        ffi::lua_rawgeti(l, block, i as ffi::lua_Integer);
        let e = ffi::lua_gettop(l);
        if !is_table(l, e) {
            // the Lua would index it; a string entry has no fields, a number is an error there
            if out.made {
                out.push(l);
            }
            ffi::lua_settop(l, slot);
            continue;
        }
        if is_call(l, e, depth) {
            out.ensure(l, block, i, n);
            inline_call(cx, &mut out, e, depth, where_, line_base, nest)?;
            ffi::lua_settop(l, slot);
            continue;
        }
        // a statement whose value is a block: expanded in turn, and copied if it changed
        field(l, e, c"op");
        let statement = truthy(l, -1);
        ffi::lua_settop(l, e);
        if statement {
            field(l, e, c"value");
            let v = ffi::lua_gettop(l);
            if truthy(l, v) {
                field(l, v, c"text");
                let is_block = ffi::lua_type(l, -1) == ffi::LUA_TNIL;
                ffi::lua_settop(l, v);
                if is_block && is_table(l, v) {
                    expand_block(cx, v, depth, where_, line_base, nest + 1)?;
                    // the expansion on top; the same table when nothing changed
                    if ffi::lua_rawequal(l, -1, v) == 0 {
                        out.ensure(l, block, i, n);
                        let x = ffi::lua_gettop(l);
                        // c = copy of e with value = x
                        ffi::lua_createtable(l, 0, 4);
                        let c = ffi::lua_gettop(l);
                        ffi::lua_pushnil(l);
                        while ffi::lua_next(l, e) != 0 {
                            // key at -2, value at -1: set c[key] = value, keep the key
                            ffi::lua_pushvalue(l, -2);
                            ffi::lua_insert(l, -2);
                            ffi::lua_rawset(l, c);
                        }
                        push_bytes(l, b"value");
                        ffi::lua_pushvalue(l, x);
                        ffi::lua_rawset(l, c);
                        ffi::lua_pushvalue(l, c);
                        out.push(l);
                        ffi::lua_settop(l, slot);
                        continue;
                    }
                    ffi::lua_settop(l, v);
                }
            }
            ffi::lua_settop(l, e);
        }
        if out.made {
            ffi::lua_pushvalue(l, e);
            out.push(l);
        }
        ffi::lua_settop(l, slot);
    }
    if !out.made {
        ffi::lua_pushvalue(l, block);
        ffi::lua_replace(l, slot);
    }
    ffi::lua_settop(l, slot);
    Ok(())
}

/// Every `find` in text replaced with value, as it is.
fn replace_all(text: Vec<u8>, find: &[u8], value: &[u8]) -> Vec<u8> {
    let found = |from: usize| text[from..].windows(find.len()).position(|w| w == find).map(|i| from + i);
    let Some(mut a) = found(0) else { return text };
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    loop {
        out.extend_from_slice(&text[i..a]);
        out.extend_from_slice(value);
        i = a + find.len();
        match found(i) {
            Some(next) => a = next,
            None => break,
        }
    }
    out.extend_from_slice(&text[i..]);
    out
}

/// The `inline_script` statement at `e`: the entries of its script into `out`.
unsafe fn inline_call(
    cx: &mut Cx<'_>,
    out: &mut Out,
    e: c_int,
    depth: u32,
    where_: &[u8],
    line_base: f64,
    nest: u32,
) -> R<()> {
    let l = cx.l;
    let mut script: Option<Vec<u8>> = None;
    let mut params: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    field(l, e, c"value");
    let v = ffi::lua_gettop(l);
    field(l, v, c"text");
    let is_token = truthy(l, -1);
    if is_token {
        script = Some(tostring_bytes(l, -1));
        ffi::lua_settop(l, v);
    } else {
        ffi::lua_settop(l, v);
        let mut i = 1;
        loop {
            ffi::lua_rawgeti(l, v, i);
            if ffi::lua_type(l, -1) == ffi::LUA_TNIL {
                ffi::lua_settop(l, v);
                break;
            }
            let p = ffi::lua_gettop(l);
            i += 1;
            field(l, p, c"op");
            let has_op = truthy(l, -1);
            ffi::lua_settop(l, p);
            if !has_op {
                ffi::lua_settop(l, v);
                continue;
            }
            field(l, p, c"key");
            let key = ffi::lua_gettop(l);
            if !truthy(l, key) {
                ffi::lua_settop(l, v);
                continue;
            }
            // value = p.value.text or pdxscript.write(p.value)
            field(l, p, c"value");
            let pv = ffi::lua_gettop(l);
            field(l, pv, c"text");
            let value = if truthy(l, -1) {
                tostring_bytes(l, -1)
            } else {
                write_block(l, pv).map_err(|e| e.0)?
            };
            ffi::lua_settop(l, pv);
            field(l, key, c"text");
            let key_text = tostring_bytes(l, -1);
            ffi::lua_settop(l, v);
            if key_text.eq_ignore_ascii_case(b"script") {
                script = Some(value);
            } else {
                params.push((key_text, value));
            }
        }
    }
    let script_text = script.clone().unwrap_or_else(|| b"nil".to_vec());
    let file_bytes = [&b"common/inline_scripts/"[..], &script_text, b".txt"].concat();
    let file = String::from_utf8_lossy(&file_bytes).into_owned();
    if cx.used != 0 {
        push_bytes(l, file.as_bytes());
        ffi::lua_pushboolean(l, 1);
        ffi::lua_rawset(l, cx.used);
    }
    let read: Result<Vec<u8>, Vec<u8>> =
        if cx.vfs.path(&file).is_some() { cx.vfs.read(&file).map_err(String::into_bytes) } else { Err(b"no such file".to_vec()) };
    // a message is bytes (it may quote the script)
    let parsed = read.and_then(|mut text| {
        for (name, value) in &params {
            text = replace_all(text, &[b"$", name.as_slice(), b"$"].concat(), value);
        }
        pdxscript::parse(text, &file).map_err(|e| e.message)
    });
    match parsed {
        Err(message) => {
            if cx.errors != 0 {
                field(l, e, c"line");
                let line = ffi::lua_tonumber(l, -1);
                ffi::lua_settop(l, v);
                let mut text = format!("line {}: inline_script ", line as i64).into_bytes();
                text.extend_from_slice(&script_text);
                text.extend_from_slice(b": ");
                text.extend_from_slice(&message);
                push_bytes(l, &text);
                let n = ffi::lua_objlen(l, cx.errors);
                ffi::lua_rawseti(l, cx.errors, n as ffi::lua_Integer + 1);
            }
        }
        Ok(doc) => {
            // the game places the call where its statement ends: `inline_script = { ... }` at
            // the line of its '}'
            let call_line;
            if !is_token {
                field(l, v, c"last");
                if truthy(l, -1) {
                    call_line = ffi::lua_tonumber(l, -1);
                } else {
                    ffi::lua_settop(l, -2);
                    field(l, e, c"line");
                    call_line = ffi::lua_tonumber(l, -1);
                }
                ffi::lua_settop(l, v);
            } else {
                field(l, e, c"line");
                call_line = ffi::lua_tonumber(l, -1);
                ffi::lua_settop(l, v);
            }
            let call_line = call_line - line_base;
            let mut inner_where = where_.to_vec();
            inner_where.extend_from_slice(format!(":{}(inline_script) {file}", call_line as i64).as_bytes());
            super::tree::push_document(l, &doc, &file)?;
            let tree = ffi::lua_gettop(l);
            expand_block(cx, tree, depth + 1, &inner_where, 0.0, nest + 1)?;
            let r = ffi::lua_gettop(l);
            let mut j = 1;
            loop {
                ffi::lua_rawgeti(l, r, j);
                if ffi::lua_type(l, -1) == ffi::LUA_TNIL {
                    break;
                }
                j += 1;
                let inner = ffi::lua_gettop(l);
                // where it came from (its line numbers are those of the inline script)
                field(l, inner, c"inline");
                if !truthy(l, -1) {
                    push_bytes(l, &inner_where);
                    ffi::lua_setfield(l, inner, c"inline".as_ptr());
                }
                ffi::lua_settop(l, inner);
                out.push(l);
            }
        }
    }
    ffi::lua_settop(l, e);
    Ok(())
}

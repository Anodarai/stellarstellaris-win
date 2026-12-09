//! Helpers the readers share: Lua's `tonumber` on a token's text, the first or last `key = value`
//! of a block (the Lua modules' `get`), and the listing of a folder on disk.

use pdxscript::{Block, Value};

/// `tonumber(s)` of a string as LuaJIT reads it: decimal (with a fraction and an exponent) or `0x`
/// hexadecimal, blanks around it allowed; nothing else (no `inf`, `nan`).
pub fn tonumber(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| c.is_ascii() && matches!(c as u8, 9..=13 | 32));
    if t.is_empty() {
        return None;
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if body.starts_with(['+', '-']) {
        return None;
    }
    let value = if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        hex.bytes().fold(0f64, |acc, b| acc * 16.0 + (b as char).to_digit(16).unwrap() as f64)
    } else {
        let ok = !body.is_empty()
            && body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
            && body.bytes().any(|b| b.is_ascii_digit());
        if !ok {
            return None;
        }
        body.parse::<f64>().ok()?
    };
    Some(if neg { -value } else { value })
}

/// `tonumber` of a token's bytes (a value that is a block is no number).
pub fn num(v: Option<Value<'_>>) -> Option<f64> {
    match v {
        Some(Value::Token(t)) => tonumber(&t.to_str_lossy()),
        _ => None,
    }
}

/// `tonumber` of a text.
pub fn num_text(t: Option<&[u8]>) -> Option<f64> {
    t.and_then(|t| tonumber(&String::from_utf8_lossy(t)))
}

/// A token's text, lossily.
pub fn text(v: Option<Value<'_>>) -> Option<String> {
    match v {
        Some(Value::Token(t)) => Some(t.to_str_lossy().into_owned()),
        _ => None,
    }
}

/// The first value of the statement whose key is `key` (compared in lower case: `key` must be given
/// in lower case), the key in any case: gfx.lua's `get`.
pub fn get_any_case<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    b.statements().find(|s| eq_lower(s.key.text, key)).map(|s| s.value)
}

/// The last value of the statement whose key is `key` in any case (a key given twice: the game
/// reads the last): models.lua's `get`.
pub fn last_any_case<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    b.statements().rev().find(|s| eq_lower(s.key.text, key)).map(|s| s.value)
}

/// The first value of the statement whose key is exactly `key`: portraits.lua's `field`.
pub fn first_exact<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    b.statements().find(|s| s.key.text == key.as_bytes()).map(|s| s.value)
}

/// The last value of the statement whose key is exactly `key`: particles.lua's `get`.
pub fn last_exact<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    b.statements().rev().find(|s| s.key.text == key.as_bytes()).map(|s| s.value)
}

/// `key` (already lower case) equals `text` with its ASCII letters lowered.
pub fn eq_lower(text: &[u8], key: &str) -> bool {
    text.len() == key.len() && text.iter().zip(key.bytes()).all(|(a, b)| a.to_ascii_lowercase() == b)
}

/// `s:gsub('^"(.*)"$', "%1")`: a text with a quote at both ends loses them.
pub fn unquote(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// The `.<ext>` files under `root/sub` on disk (recursively; the extension in any case) as sorted
/// relative paths with `/`: the simulation's `RUST.list_files`, which the Lua readers listed
/// folders with. It reads the game folder only, not the mods.
pub fn list_files(root: &str, sub: &str, ext: &str) -> Vec<String> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, ext: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, ext, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let base = std::path::Path::new(root);
    let mut out = Vec::new();
    walk(base, &base.join(sub), ext, &mut out);
    out.sort();
    out
}

/// The subfolders under a folder of the game, as relative paths, recursively, sorted per level
/// (the renderer's `RENDER_SUBDIRS`).
pub fn subdirs(root: &str, rel: &str) -> Vec<String> {
    fn walk(base: &std::path::Path, rel: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(base.join(rel)) else { return };
        let mut dirs: Vec<String> =
            rd.flatten().filter(|e| e.path().is_dir()).map(|e| format!("{rel}/{}", e.file_name().to_string_lossy())).collect();
        dirs.sort();
        for d in dirs {
            out.push(d.clone());
            walk(base, &d, out);
        }
    }
    let mut out = Vec::new();
    walk(std::path::Path::new(root), rel, &mut out);
    out
}

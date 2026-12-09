//! Numbers as the Lua side writes and reads them. A Rust port must produce the same text as the
//! Lua it replaces, so these follow LuaJIT, not Rust's own formatting:
//!
//! - [`number_text`]: `core.lua`'s `number_text` (what `S.set_value` and the save's writer use):
//!   an integer as `%d`, else `%.5f` with the trailing zeros dropped (`2.999999` gives `3.`);
//! - [`lua_tostring`]: Lua's `tostring(n)` (`%.14g`), which the engine's writers use when they pass
//!   `tostring(x)` (`world.set_entry`, `append_value`, `push`): the entry then holds *text*;
//! - [`lua_tonumber`]: Lua's `tonumber(s)` (LuaJIT's `lj_strscan`), which `world.field` applies to
//!   every token.
//!
//! The three are checked against the Lua runtime on every string of a loaded world and on a set of
//! edge cases (`tests/world_api.rs`).

/// LuaJIT's `string.format("%d", v)` for a double: the conversion to int64 (x86's `cvttsd2si`,
/// which gives i64::MIN for what does not fit, NaN and the infinities included).
fn format_d(v: f64) -> String {
    let i = if v.is_finite() && v >= -9.223372036854775808e18 && v < 9.223372036854775808e18 { v as i64 } else { i64::MIN };
    i.to_string()
}

/// NaN and the infinities as LuaJIT's formatter writes them.
fn special(v: f64) -> Option<&'static str> {
    if v.is_nan() {
        // (LuaJIT writes the sign of a NaN: 0/0 on x86 is -nan)
        return Some(if v.is_sign_negative() { "-nan" } else { "nan" });
    }
    if v.is_infinite() {
        return Some(if v < 0.0 { "-inf" } else { "inf" });
    }
    None
}

/// `string.format("%.5f", v)`.
pub fn format_f5(v: f64) -> String {
    if let Some(s) = special(v) {
        return s.to_string();
    }
    format!("{v:.5}")
}

/// `core.lua`'s `number_text(v)`: a number as the save writes it.
///
/// One known difference: LuaJIT 2.1's own `%f` (`lj_strfmt_num`) writes garbage for many |v|
/// below about 4.7e-153 (`string.format("%.5f", 1e-300)` gives "828186723201256137.49931"); this
/// writes the zero C writes. `tests/world_api.rs` leaves |v| < 2^-500 out of its comparison.
pub fn number_text(v: f64) -> String {
    if v == v.floor() {
        return format_d(v);
    }
    let s = format_f5(v);
    s.trim_end_matches('0').to_string()
}

/// C's `%.{prec}g` (LuaJIT's `tostring` is `%.14g`).
pub fn format_g(v: f64, prec: usize) -> String {
    if let Some(s) = special(v) {
        return s.to_string();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let p = prec.max(1);
    // the exponent after rounding to p significant digits
    let e = format!("{:.*e}", p - 1, v);
    let (mant, exp) = e.split_once('e').unwrap();
    let x: i32 = exp.parse().unwrap();
    if x < -4 || x >= p as i32 {
        let mant = strip_zeros(mant);
        let sign = if x < 0 { '-' } else { '+' };
        format!("{mant}e{sign}{:02}", x.abs())
    } else {
        let decimals = (p as i32 - 1 - x).max(0) as usize;
        strip_zeros(&format!("{v:.decimals$}")).to_string()
    }
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// Lua's `tostring(n)` for a number.
pub fn lua_tostring(v: f64) -> String {
    format_g(v, 14)
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Lua's `tonumber(s)` (LuaJIT 2.1, `lj_strscan` with `STRSCAN_OPT_TONUM`): spaces around, a sign,
/// a decimal number (`1`, `1.`, `.5`, `1e5`), a hexadecimal one (`0x1F`, `0x1.8p1`), a binary
/// one (`0b101`), or `inf`, `infinity`, `nan` (any case); else None.
pub fn lua_tonumber(s: &[u8]) -> Option<f64> {
    let mut a = 0;
    let mut b = s.len();
    while a < b && is_space(s[a]) {
        a += 1;
    }
    while b > a && is_space(s[b - 1]) {
        b -= 1;
    }
    let t = &s[a..b];
    if t.is_empty() {
        return None;
    }
    let (neg, body) = match t[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let v = scan_unsigned(body)?;
    Some(if neg { -v } else { v })
}

fn scan_unsigned(t: &[u8]) -> Option<f64> {
    if t.is_empty() {
        return None;
    }
    if !t[0].is_ascii_digit() && t[0] != b'.' {
        let lower: Vec<u8> = t.iter().map(|c| c.to_ascii_lowercase()).collect();
        return match lower.as_slice() {
            b"inf" | b"infinity" => Some(f64::INFINITY),
            b"nan" => Some(f64::NAN),
            _ => None,
        };
    }
    if t.len() > 2 && t[0] == b'0' && (t[1] | 0x20) == b'x' {
        return scan_hex(&t[2..]);
    }
    if t.len() > 2 && t[0] == b'0' && (t[1] | 0x20) == b'b' {
        return scan_bin(&t[2..]);
    }
    // digits [. digits] [e [+-] digits], at least one digit before the exponent
    let mut i = 0;
    let mut digits = 0;
    while i < t.len() && t[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < t.len() && t[i] == b'.' {
        i += 1;
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < t.len() && (t[i] | 0x20) == b'e' {
        i += 1;
        if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
            i += 1;
        }
        let from = i;
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
        }
        if i == from {
            return None;
        }
    }
    if i != t.len() {
        return None;
    }
    // (the grammar checked above; Rust's parse is correctly rounded, as lj_strscan is)
    std::str::from_utf8(t).ok()?.parse::<f64>().ok()
}

/// LuaJIT's binary numbers (`0b101`: `strscan_bin`): binary digits only, no point and no
/// exponent, at most 64 after the leading zeros.
fn scan_bin(t: &[u8]) -> Option<f64> {
    if !t.iter().all(|&c| c == b'0' || c == b'1') {
        return None;
    }
    let digits = &t[t.iter().position(|&c| c != b'0').unwrap_or(t.len())..];
    if digits.len() > 64 {
        return None;
    }
    Some(digits.iter().fold(0u64, |x, &c| (x << 1) | (c & 1) as u64) as f64)
}

fn scan_hex(t: &[u8]) -> Option<f64> {
    let mut i = 0;
    let mut mant: f64 = 0.0;
    let mut digits = 0;
    let mut frac_digits = 0i32;
    let mut seen_dot = false;
    while i < t.len() {
        let c = t[i];
        let d = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            b'.' if !seen_dot => {
                seen_dot = true;
                i += 1;
                continue;
            }
            _ => break,
        };
        mant = mant * 16.0 + d as f64;
        digits += 1;
        if seen_dot {
            frac_digits += 1;
        }
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    let mut exp: i32 = 0;
    if i < t.len() && (t[i] | 0x20) == b'p' {
        i += 1;
        let neg = i < t.len() && t[i] == b'-';
        if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
            i += 1;
        }
        let from = i;
        while i < t.len() && t[i].is_ascii_digit() {
            exp = exp.saturating_mul(10).saturating_add((t[i] - b'0') as i32);
            i += 1;
        }
        if i == from {
            return None;
        }
        if neg {
            exp = -exp;
        }
    }
    if i != t.len() {
        return None;
    }
    Some(mant * 2f64.powi(exp - 4 * frac_digits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_text_as_core_lua() {
        assert_eq!(number_text(3.0), "3");
        assert_eq!(number_text(-12.0), "-12");
        assert_eq!(number_text(1.5), "1.5");
        assert_eq!(number_text(0.123456), "0.12346");
        assert_eq!(number_text(2.999999), "3.");
        assert_eq!(number_text(-0.000001), "-0.");
        assert_eq!(number_text(-0.0), "0");
    }

    #[test]
    fn tostring_as_lua() {
        assert_eq!(lua_tostring(29.0), "29");
        assert_eq!(lua_tostring(0.1), "0.1");
        assert_eq!(lua_tostring(1.0 / 3.0), "0.33333333333333");
        assert_eq!(lua_tostring(1e20), "1e+20");
        assert_eq!(lua_tostring(1.5e-5), "1.5e-05");
        assert_eq!(lua_tostring(123456789012345.0), "1.2345678901234e+14");
        assert_eq!(lua_tostring(-0.0), "-0");
        assert_eq!(lua_tostring(100.0), "100");
    }

    #[test]
    fn tonumber_as_lua() {
        assert_eq!(lua_tonumber(b"12"), Some(12.0));
        assert_eq!(lua_tonumber(b" 1.50000 "), Some(1.5));
        assert_eq!(lua_tonumber(b"-.5"), Some(-0.5));
        assert_eq!(lua_tonumber(b"5."), Some(5.0));
        assert_eq!(lua_tonumber(b"1e3"), Some(1000.0));
        assert_eq!(lua_tonumber(b"0x10"), Some(16.0));
        assert_eq!(lua_tonumber(b"2210.01.01"), None);
        assert_eq!(lua_tonumber(b"yes"), None);
        assert_eq!(lua_tonumber(b"."), None);
        assert_eq!(lua_tonumber(b"1e"), None);
        assert_eq!(lua_tonumber(b""), None);
    }
}

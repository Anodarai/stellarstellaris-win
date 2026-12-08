//! The few Lua string rules the ported modules rely on: the C locale's character classes (Lua
//! patterns' `%s`, `%w`, `%u`, `%d`), `tostring` of a number (`%.14g`), `tonumber` of a
//! string, `string.format("%d" | "%.Nf")` as LuaJIT writes them, and `%` (floored modulo).

/// `%s`: C `isspace` in the C locale.
pub fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `%w`: C `isalnum` in the C locale.
pub fn is_alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// The first byte of `s` that is an ASCII upper-case letter (`s:match("%u")`).
pub fn first_upper(s: &[u8]) -> Option<u8> {
    s.iter().copied().find(|b| b.is_ascii_uppercase())
}

/// The first ASCII digit of `s`, as a number (`tonumber(s:match("%d"))`).
pub fn first_digit(s: &[u8]) -> Option<usize> {
    s.iter().copied().find(|b| b.is_ascii_digit()).map(|b| (b - b'0') as usize)
}

/// Whether `needle` occurs in `hay` (`hay:find(needle, 1, true) ~= nil`).
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle, 0).is_some()
}

/// The position of `needle` in `hay` at or after `from`.
pub fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

/// Every occurrence of `from` replaced by `to`, left to right, without overlaps (`gsub` with an
/// escaped pattern and replacement).
pub fn replace_all(s: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() {
        return s.to_vec();
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while let Some(j) = find(s, from, i) {
        out.extend_from_slice(&s[i..j]);
        out.extend_from_slice(to);
        i = j + from.len();
    }
    out.extend_from_slice(&s[i..]);
    out
}

/// LuaJIT's text of a non-finite number (`inf`, `-inf`, `nan`, `-nan`).
fn non_finite(v: f64) -> String {
    if v.is_nan() {
        if v.is_sign_negative() { "-nan".into() } else { "nan".into() }
    } else if v > 0.0 {
        "inf".into()
    } else {
        "-inf".into()
    }
}

/// `string.format("%.Nf", v)`.
pub fn fmt_fixed(v: f64, decimals: usize) -> String {
    if !v.is_finite() {
        return non_finite(v);
    }
    format!("{:.*}", decimals, v)
}

/// `string.format("%d", v)` of a whole number: the conversion of x86-64 (`cvttsd2si`), the
/// smallest integer for what does not fit.
pub fn fmt_int(v: f64) -> String {
    let i = if v.is_finite() && v > -9.223_372_036_854_776e18 && v < 9.223_372_036_854_776e18 {
        v as i64
    } else {
        i64::MIN
    };
    i.to_string()
}

/// `tostring(v)` of a number: `%.14g`.
pub fn num2str(v: f64) -> String {
    if !v.is_finite() {
        return non_finite(v);
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    const P: i32 = 14;
    // the exponent after rounding to P significant digits
    let sci = format!("{:.*e}", (P - 1) as usize, v);
    let (mantissa, exp) = sci.split_once('e').expect("exponent");
    let x: i32 = exp.parse().expect("exponent");
    if x < -4 || x >= P {
        let mut m = mantissa.to_string();
        if m.contains('.') {
            while m.ends_with('0') {
                m.pop();
            }
            if m.ends_with('.') {
                m.pop();
            }
        }
        let sign = if x < 0 { '-' } else { '+' };
        format!("{m}e{sign}{:02}", x.abs())
    } else {
        let mut s = format!("{:.*}", (P - 1 - x) as usize, v);
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
        s
    }
}

/// `tonumber(s)` of a string: decimal (with a fraction and an exponent) or `0x` hexadecimal,
/// blanks around it allowed; nothing else (no `inf`, `nan`).
pub fn tonumber(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| c.is_ascii() && is_space(c as u8));
    if t.is_empty() {
        return None;
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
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

/// Lua's `a % b` for numbers: `a - floor(a / b) * b`.
pub fn lua_mod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

/// Bytes as text: valid UTF-8 as it is, else with replacement characters.
pub fn text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tostring_numbers() {
        assert_eq!(num2str(1.0), "1");
        assert_eq!(num2str(-12.5), "-12.5");
        assert_eq!(num2str(0.1), "0.1");
        assert_eq!(num2str(1e15), "1e+15");
        assert_eq!(num2str(123456789012345.0), "1.2345678901234e+14");
        assert_eq!(num2str(1e-5), "1e-05");
        assert_eq!(num2str(0.0001), "0.0001");
        assert_eq!(num2str(1.0 / 3.0), "0.33333333333333");
    }

    #[test]
    fn tonumber_strings() {
        assert_eq!(tonumber("1"), Some(1.0));
        assert_eq!(tonumber(" 12 "), Some(12.0));
        assert_eq!(tonumber("0x10"), Some(16.0));
        assert_eq!(tonumber("1e2"), Some(100.0));
        assert_eq!(tonumber("inf"), None);
        assert_eq!(tonumber("abc"), None);
        assert_eq!(tonumber(""), None);
    }
}

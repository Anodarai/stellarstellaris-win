//! Byte patterns inside the game's functions (was lua_sigmatch + `stellar/code.lua`).
//!
//! The syntax is sigmatch's, with its Ghidra bit format on: bytes separated by spaces, each
//!   `c6`          that byte
//!   `??` / `**`   any byte
//!   `?5` / `5?`   one nibble given (`?` or `*` or `.` for the other)
//!   `[01001.00]`  eight bits, most significant first: `0`, `1`, or `.` (`?`, `*`) for any
//! A pattern is searched in a function's code (its bytes read through `Memory`), and every
//! position where it matches is a match, overlapping ones included, in address order.

use crate::memory::Memory;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    /// (value, mask) per byte: a byte `b` matches when `b & mask == value`
    bytes: Vec<(u8, u8)>,
}

fn wild(c: char) -> bool {
    c == '?' || c == '*' || c == '.'
}

fn nibble(c: char) -> Option<u8> {
    c.to_digit(16).map(|d| d as u8)
}

impl Pattern {
    pub fn parse(text: &str) -> Result<Pattern, String> {
        let mut bytes = Vec::new();
        for token in text.split(' ').filter(|t| !t.is_empty()) {
            let chars: Vec<char> = token.chars().collect();
            let byte = if chars.len() == 10 && chars[0] == '[' && chars[9] == ']' {
                let (mut value, mut mask) = (0u8, 0u8);
                for (i, &c) in chars[1..9].iter().enumerate() {
                    let bit = 0x80u8 >> i;
                    match c {
                        '0' => mask |= bit,
                        '1' => {
                            mask |= bit;
                            value |= bit
                        }
                        c if wild(c) => {}
                        _ => return Err(format!("'{token}': a bit is 0, 1 or ., got '{c}'")),
                    }
                }
                (value, mask)
            } else if chars.len() == 2 {
                let (l, r) = (chars[0], chars[1]);
                match (wild(l), wild(r)) {
                    (true, true) => (0, 0),
                    (true, false) => (nibble(r).ok_or_else(|| format!("'{token}' is not a byte"))?, 0x0f),
                    (false, true) => (nibble(l).ok_or_else(|| format!("'{token}' is not a byte"))? << 4, 0xf0),
                    (false, false) => {
                        let hi = nibble(l).ok_or_else(|| format!("'{token}' is not a byte"))?;
                        let lo = nibble(r).ok_or_else(|| format!("'{token}' is not a byte"))?;
                        (hi << 4 | lo, 0xff)
                    }
                }
            } else {
                return Err(format!("'{token}' is neither a byte (two hex digits) nor eight bits in []"));
            };
            bytes.push(byte);
        }
        if bytes.is_empty() {
            return Err("empty pattern".into());
        }
        Ok(Pattern { bytes })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn matches_at(&self, code: &[u8], at: usize) -> bool {
        code.len() >= at + self.bytes.len() && self.bytes.iter().zip(&code[at..]).all(|(&(v, m), &b)| b & m == v)
    }

    /// The offsets in `code` where the pattern matches.
    pub fn find_all(&self, code: &[u8]) -> Vec<usize> {
        if code.len() < self.bytes.len() {
            return Vec::new();
        }
        (0..=code.len() - self.bytes.len()).filter(|&i| self.matches_at(code, i)).collect()
    }
}

/// A function's code, read once: patterns are searched in it.
pub struct Region {
    pub start: u64,
    pub code: Vec<u8>,
}

impl Region {
    /// `[start, end)` read through `memory`.
    pub fn read(memory: &dyn Memory, start: u64, end: u64) -> Result<Region, String> {
        let size = end.checked_sub(start).filter(|&s| s > 0 && s < 1 << 24).ok_or_else(|| format!("bad region {start:#x}..{end:#x}"))?;
        let code = memory.bytes(start, size as usize).ok_or_else(|| format!("cannot read {size} bytes at {start:#x}"))?;
        Ok(Region { start, code })
    }

    /// The addresses where `pattern` matches.
    pub fn find(&self, pattern: &Pattern) -> Vec<u64> {
        pattern.find_all(&self.code).into_iter().map(|o| self.start + o as u64).collect()
    }

    /// `count` given: exactly that many matches, else an error naming `what`.
    pub fn find_count(&self, what: &str, pattern: &Pattern, count: usize) -> Result<Vec<u64>, String> {
        let m = self.find(pattern);
        if m.len() == count {
            Ok(m)
        } else {
            Err(format!("{what}: {} matches, expected {count}", m.len()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax() {
        let p = Pattern::parse("c6 05 ?? ?5 5? [01001.00]").unwrap();
        assert_eq!(p.bytes, vec![(0xc6, 0xff), (0x05, 0xff), (0, 0), (0x05, 0x0f), (0x50, 0xf0), (0x48, 0xfb)]);
        assert!(Pattern::parse("c").is_err());
        assert!(Pattern::parse("zz").is_err());
        assert!(Pattern::parse("[0100100]").is_err());
        assert!(Pattern::parse("").is_err());
    }

    #[test]
    fn search() {
        // `cmp [rip+x], rax`: 48 39 05 xx xx xx xx; REX.W with or without R
        let p = Pattern::parse("[01001.00] 39 [00...101] ?? ?? ?? ??").unwrap();
        let code = [0x90, 0x48, 0x39, 0x05, 1, 2, 3, 4, 0x4c, 0x39, 0x0d, 5, 6, 7, 8, 0x48, 0x39, 0xc0];
        assert_eq!(p.find_all(&code), vec![1, 8]);
        let q = Pattern::parse("aa aa").unwrap();
        assert_eq!(q.find_all(&[0xaa, 0xaa, 0xaa]), vec![0, 1]);
    }
}

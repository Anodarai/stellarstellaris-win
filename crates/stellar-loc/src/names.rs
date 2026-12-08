//! A save's names localised, as the game shows them. Port of `sim/render/lua/render/names.lua`.
//!
//! ```
//! use stellar_loc::{names, NameBlock};
//! let n = NameBlock::key("%ACRONYM%").var("base", NameBlock::literal("Uthabulan Order"));
//! assert_eq!(names::format(None, &n), "UOR");
//! ```
//!
//! A name block is a localisation key (or the name itself with `literal = yes`) and the variables
//! its text takes: `$NAME$` (and `[NAME]`) in the text are the variable's own name, formatted the
//! same way. Keys the engine fills itself: `%ACRONYM%` (the initials of its `base`), `%SEQ%` and
//! the like (their first variable). A key that is no localisation key is the name (the name
//! lists' entries are keys of localisation/*/name_lists too; a save's own names are plain).
//!
//! The Lua puts the variables into the text in its table's order, which Lua leaves unspecified;
//! this port uses the block's order. They differ only for a variable whose text holds another's
//! `$NAME$`, which no save has shown.

use crate::luastr::{contains, is_space, lua_mod, num2str, replace_all, text, tonumber};
use crate::Localisation;

/// A name block: `name = { key = "..." [literal = yes] variables = { { key = "..." value = {
/// ... } } ... } }` (the renderer's `galaxy.name_block`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameBlock {
    pub key: String,
    pub literal: bool,
    pub vars: Vec<NameVar>,
}

/// A variable of a name block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameVar {
    pub key: String,
    pub value: NameBlock,
}

impl NameBlock {
    /// A block with a localisation key and no variables.
    pub fn key(key: &str) -> Self {
        NameBlock { key: key.to_string(), literal: false, vars: Vec::new() }
    }

    /// A literal name.
    pub fn literal(name: &str) -> Self {
        NameBlock { key: name.to_string(), literal: true, vars: Vec::new() }
    }

    /// This block with a variable added.
    pub fn var(mut self, key: &str, value: NameBlock) -> Self {
        self.vars.push(NameVar { key: key.to_string(), value });
        self
    }
}

/// The initials, made up to three letters from the last word ("Uthabulan Order": UOR, as the
/// game's ship prefixes show it).
fn acronym(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut last: &[u8] = b"";
    for w in s.split(|&b| is_space(b)).filter(|w| !w.is_empty()) {
        out.push(w[0].to_ascii_uppercase());
        last = w;
    }
    let mut k = 2;
    while out.len() < 3 && k <= last.len() {
        out.push(last[k - 1].to_ascii_uppercase());
        k += 1;
    }
    out
}

/// The name a block stands for.
pub fn format(loc: Option<&Localisation>, n: &NameBlock) -> String {
    text(format_bytes(loc, n, 0))
}

/// The variables' texts in the block's order, a later variable of the same key replacing an
/// earlier one's text in its place.
struct Vars(Vec<(String, Vec<u8>)>);

impl Vars {
    fn get(&self, key: &str) -> Option<&[u8]> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| &v[..])
    }

    fn set(&mut self, key: &str, v: Vec<u8>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = v,
            None => self.0.push((key.to_string(), v)),
        }
    }
}

fn format_bytes(loc: Option<&Localisation>, n: &NameBlock, depth: usize) -> Vec<u8> {
    if depth > 8 {
        return Vec::new();
    }
    let key = n.key.as_bytes();
    if n.literal {
        return key.to_vec();
    }
    let mut vars = Vars(Vec::new());
    let mut first: Option<Vec<u8>> = None;
    for v in &n.vars {
        let t = format_bytes(loc, &v.value, depth + 1);
        if first.is_none() {
            first = Some(t.clone());
        }
        vars.set(&v.key, t);
    }
    let first = first.as_deref();
    // key:match("^%%(.+)%%$")
    let engine = (key.len() >= 3 && key[0] == b'%' && key[key.len() - 1] == b'%').then(|| &key[1..key.len() - 1]);
    if engine == Some(b"SEQ") {
        if let Some(t) = sequence(loc, n) {
            return t;
        }
    }
    if let Some(engine) = engine {
        return engine_name(loc, engine, &vars, first);
    }
    let raw = loc.and_then(|l| l.raw_bytes(&n.key));
    let mut t: Vec<u8> = raw.unwrap_or(key).to_vec();
    // a plain word with a name after it ("Sacred" with "Uthabulan Order") [I]
    if let Some(one) = vars.get("1") {
        if !t.contains(&b'$') {
            t.push(b' ');
            t.extend_from_slice(one);
        }
    }
    // a station's name whose text leaves out its planet ("Starbase") has the planet before it
    // (the game's outliner: "Ithni Zerak A Sta...") [I]
    if let Some(planet) = vars.get("PLANET") {
        if !contains(&t, b"$PLANET$") && !contains(&t, b"[PLANET]") {
            let mut p = planet.to_vec();
            p.push(b' ');
            p.extend(t);
            t = p;
        }
    }
    for (k, v) in &vars.0 {
        t = replace_all(&t, format!("${k}$").as_bytes(), v);
        t = replace_all(&t, format!("[{k}]").as_bytes(), v);
    }
    match loc {
        Some(l) => crate::localisation::plain_bytes(&l.resolve_bytes(&t, 0)),
        None => t,
    }
}

/// A numbered name (an army's "1st Hardshell Defenders": `{ key = "%SEQ%" variables = { fmt = {
/// key = "MOL4_HARDSHELLDEFENDERS" } num = { key = "1" } } }`): fmt's text with $ORD$ the
/// number's ordinal (the ORD localisation's rule: 11th..19th, else 1st, 2nd, 3rd, else th) and
/// $NUM$ the number [V] the localisation, the game's frame.
fn sequence(loc: Option<&Localisation>, n: &NameBlock) -> Option<Vec<u8>> {
    let (mut fmt, mut num) = (None, None);
    for v in &n.vars {
        if v.key == "fmt" {
            fmt = Some(v.value.key.as_str());
        } else if v.key == "num" {
            num = tonumber(&v.value.key);
        }
    }
    let (fmt, num) = (fmt?, num?);
    let mut t: Vec<u8> = loc.and_then(|l| l.raw_bytes(fmt)).unwrap_or(fmt.as_bytes()).to_vec();
    let m100 = lua_mod(num, 100.0);
    let suffix = if (10.0..=19.0).contains(&m100) {
        "th"
    } else {
        match lua_mod(num, 10.0) {
            x if x == 1.0 => "st",
            x if x == 2.0 => "nd",
            x if x == 3.0 => "rd",
            _ => "th",
        }
    };
    let ord = format!("{}{suffix}", num2str(num));
    t = replace_all(&t, b"$ORD$", ord.as_bytes());
    t = replace_all(&t, b"$NUM$", num2str(num).as_bytes());
    Some(match loc {
        Some(l) => crate::localisation::plain_bytes(&l.resolve_bytes(&t, 0)),
        None => t,
    })
}

/// The names the engine makes itself (`%ACRONYM%`, `%ADJECTIVE%`, `%LEADER_N%`, `%ADJ%`, and
/// the rest: their `base` or first variable).
fn engine_name(loc: Option<&Localisation>, engine: &[u8], vars: &Vars, first: Option<&[u8]>) -> Vec<u8> {
    match engine {
        b"ACRONYM" => acronym(vars.get("base").or(first).unwrap_or(b"")),
        b"ADJECTIVE" => {
            // the adjective and the noun after it ("Uthabulan Order"); a word with an ending the
            // localisation's adj_NN<ending> keys name takes their form, `*` the word without the
            // ending, the longest ending first ("Mandasura": adj_NNa "*an", "Mandasuran")
            let mut a: Vec<u8> = vars.get("adjective").or(first).unwrap_or(b"").to_vec();
            let noun = vars.get("1");
            if let (Some(l), Some(_)) = (loc, vars.get("adjective")) {
                let len = a.len() as isize;
                let mut k = 3.min(len - 1);
                while k >= 1 {
                    let ku = k as usize;
                    let ending = &a[a.len() - ku..];
                    let key = format!("adj_NN{}", String::from_utf8_lossy(ending));
                    // a key made of bytes the Lua would look up as they are
                    let found = std::str::from_utf8(ending).is_ok() && l.has(&key);
                    if found {
                        let raw = l.raw_bytes(&key).unwrap_or(b"");
                        let form: Vec<u8> = raw.iter().copied().take_while(|&b| !is_space(b)).collect();
                        let stem = a[..a.len() - ku].to_vec();
                        a = replace_all(&form, b"*", &stem);
                        break;
                    }
                    k -= 1;
                }
            }
            match (noun, vars.get("adjective")) {
                (Some(noun), Some(_)) => {
                    let mut o = a;
                    o.push(b' ');
                    o.extend_from_slice(noun);
                    o
                }
                _ => a,
            }
        }
        _ if is_leader(engine) => {
            // a leader's full name: its N parts in order ("%LEADER_2%" with "Oneggon" and
            // "Oilskin": "Oneggon Oilskin", the research view's head of research) [I]
            let count = tonumber(std::str::from_utf8(&engine[7..]).unwrap_or("0")).unwrap_or(0.0) as usize;
            let parts: Vec<&[u8]> = (1..=count).filter_map(|i| vars.get(&i.to_string())).collect();
            parts.join(&b' ')
        }
        // its name ("Sacred Uthabulan Order")
        b"ADJ" => vars.get("1").or(first).unwrap_or(b"").to_vec(),
        _ => vars.get("base").or(first).unwrap_or(b"").to_vec(),
    }
}

/// `LEADER_<digits>`.
fn is_leader(engine: &[u8]) -> bool {
    engine.len() > 7 && engine.starts_with(b"LEADER_") && engine[7..].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_names() {
        let n = NameBlock::key("%ACRONYM%").var("base", NameBlock::literal("Uthabulan Order"));
        assert_eq!(format(None, &n), "UOR");
        let n = NameBlock::key("%LEADER_2%").var("1", NameBlock::literal("Oneggon")).var("2", NameBlock::literal("Oilskin"));
        assert_eq!(format(None, &n), "Oneggon Oilskin");
        let n = NameBlock::key("%SEQ%").var("fmt", NameBlock::key("$ORD$ Defenders")).var("num", NameBlock::key("12"));
        assert_eq!(format(None, &n), "12th Defenders");
        let n = NameBlock::key("%SEQ%").var("fmt", NameBlock::key("$ORD$ Defenders")).var("num", NameBlock::key("22"));
        assert_eq!(format(None, &n), "22nd Defenders");
    }

    #[test]
    fn adjectives() {
        let mut loc = Localisation::new();
        loc.read_text(" adj_NNa:0 \"*an\"\n", false);
        let n = NameBlock::key("%ADJECTIVE%").var("adjective", NameBlock::literal("Mandasura")).var("1", NameBlock::literal("Order"));
        assert_eq!(format(Some(&loc), &n), "Mandasuran Order");
    }

    #[test]
    fn plain_names() {
        let mut loc = Localisation::new();
        loc.read_text(" PREFIX_NAME_FORMAT:0 \"$PREFIX$ $NAME$\"\n SHIP:0 \"Hydrozoan\"\n STARBASE:0 \"Starbase\"\n", false);
        let n = NameBlock::key("PREFIX_NAME_FORMAT").var("PREFIX", NameBlock::literal("UNS")).var("NAME", NameBlock::key("SHIP"));
        assert_eq!(format(Some(&loc), &n), "UNS Hydrozoan");
        let n = NameBlock::key("STARBASE").var("PLANET", NameBlock::literal("Ithni"));
        assert_eq!(format(Some(&loc), &n), "Ithni Starbase");
        let n = NameBlock::key("Sacred").var("1", NameBlock::literal("Order"));
        assert_eq!(format(Some(&loc), &n), "Sacred Order");
    }
}

//! The functions the DLL uses and their stellar-fnmatch signatures (was `lua/stellar/functions.lua`
//! and the generated `lua/stellar/signatures.lua`), as data: `data/functions.tsv` and
//! `data/signatures.tsv`, compiled in and parsed once.

use std::collections::HashMap;
use std::sync::OnceLock;

pub const FUNCTIONS_TSV: &str = include_str!("../data/functions.tsv");
pub const SIGNATURES_TSV: &str = include_str!("../data/signatures.tsv");

#[derive(Debug, Clone)]
pub struct Reference {
    pub id: String,
    pub version: String,
    pub md5: String,
    pub build: String,
}

/// One function's signatures in one reference build.
#[derive(Debug, Clone)]
pub struct FromReference {
    pub reference: usize,
    pub rva: u32,
    /// parsed signatures, in the file's order (most reliable first)
    pub signatures: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct Signatures {
    /// (name, what), in functions.tsv's order
    pub functions: Vec<(String, String)>,
    pub references: Vec<Reference>,
    /// name -> overloads (1-based in the file, 0-based here) -> per reference build, newest first
    pub by_name: HashMap<String, Vec<Vec<FromReference>>>,
    /// signatures the engine could not parse (left out), as "name: text: why"
    pub bad: Vec<String>,
}

impl Signatures {
    pub fn parse(functions_tsv: &str, signatures_tsv: &str) -> Result<Signatures, String> {
        let mut s = Signatures::default();
        for (n, line) in functions_tsv.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let (name, what) = line.split_once('\t').ok_or_else(|| format!("functions.tsv:{}: no tab", n + 1))?;
            s.functions.push((name.to_string(), what.to_string()));
        }
        for (n, line) in signatures_tsv.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let at = |what: &str| format!("signatures.tsv:{}: {}", n + 1, what);
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "reference" if f.len() >= 6 => s.references.push(Reference {
                    id: f[2].into(),
                    version: f[3].into(),
                    md5: f[4].into(),
                    build: f[5].into(),
                }),
                "function" if f.len() >= 6 => {
                    let overload: usize = f[2].parse().map_err(|_| at("bad overload"))?;
                    let reference: usize = f[3].parse().map_err(|_| at("bad reference"))?;
                    let rva = u32::from_str_radix(f[4], 16).map_err(|_| at("bad rva"))?;
                    let mut signatures = Vec::new();
                    for text in f[5].split(' ').filter(|t| !t.is_empty()) {
                        match fnmatch::sigs::parse(text) {
                            Ok(sig) => signatures.push(sig),
                            Err(e) => s.bad.push(format!("{}: {}: {}", f[1], text, e)),
                        }
                    }
                    let overloads = s.by_name.entry(f[1].to_string()).or_default();
                    if overload == 0 {
                        return Err(at("overloads count from 1"));
                    }
                    if overloads.len() < overload {
                        overloads.resize_with(overload, Vec::new);
                    }
                    overloads[overload - 1].push(FromReference { reference, rva, signatures });
                }
                _ => return Err(at("unknown line")),
            }
        }
        Ok(s)
    }

    /// The compiled-in data.
    pub fn get() -> &'static Signatures {
        static S: OnceLock<Signatures> = OnceLock::new();
        S.get_or_init(|| Signatures::parse(FUNCTIONS_TSV, SIGNATURES_TSV).expect("the compiled-in signature data parses"))
    }

    /// The alternatives of a function (an overload, 0 = the first): every reference build's
    /// signatures, the newest build's first (`resolve.alternatives` of the Lua). Each alternative
    /// is one signature.
    pub fn alternatives(&self, name: &str, overload: usize) -> Vec<u64> {
        self.by_name
            .get(name)
            .and_then(|o| o.get(overload))
            .map(|refs| refs.iter().flat_map(|r| r.signatures.iter().copied()).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_parses() {
        let s = Signatures::get();
        assert_eq!(s.functions.len(), 72);
        assert_eq!(s.references.len(), 3);
        assert!(s.bad.is_empty(), "{:?}", &s.bad[..s.bad.len().min(5)]);
        for (name, _) in &s.functions {
            assert!(!s.alternatives(name, 0).is_empty(), "{name} has no signature");
        }
        assert_eq!(s.by_name["CLexer::CLexer"].len(), 2);
    }
}

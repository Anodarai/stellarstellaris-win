//! pdxversions.lua : which versions of the game know the keywords a script uses. Every trigger,
//! effect, scope link and member the game reads is a keyword compiled into its static lexer; the
//! Lua library's oracle read that table from every build measured (`data/keywords.tsv`). A script
//! that uses a keyword a version does not have cannot be read as meant by that version.
//!
//! Only built-in keywords count: a scripted trigger or effect, an event, a technology is defined in
//! script and is no keyword. The versions are those measured; a version between two measured ones
//! is unknown: it may have a keyword first measured after it.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::ast::{Ast, Node, NodeKind, ValueType};

struct Data {
    versions: Vec<&'static str>,
    /// keyword -> the ranges of measured versions that have it
    words: HashMap<&'static [u8], &'static str>,
}

fn data() -> &'static Data {
    static DATA: OnceLock<Data> = OnceLock::new();
    DATA.get_or_init(|| {
        let text: &'static str = include_str!("../data/keywords.tsv");
        let mut data = Data { versions: Vec::new(), words: HashMap::new() };
        for line in text.lines() {
            if let Some(measured) = line.strip_prefix("# measured: ") {
                data.versions.extend(measured.split_whitespace());
            } else if !line.starts_with('#') {
                if let Some((word, ranges)) = line.split_once('\t') {
                    data.words.insert(word.as_bytes(), ranges);
                }
            }
        }
        data
    })
}

/// The versions measured, in order.
pub fn measured() -> &'static [&'static str] {
    &data().versions
}

/// which measured versions have the keyword (lower case)
fn present(word: &[u8]) -> Option<Vec<bool>> {
    let d = data();
    let ranges = d.words.get(word)?;
    let index = |v: &str| d.versions.iter().position(|&x| x == v);
    let mut set = vec![false; d.versions.len()];
    for range in ranges.split(',') {
        let (a, b) = range.split_once("..").unwrap_or((range, range));
        let (Some(a), Some(b)) = (index(a), index(b)) else { continue };
        set.iter_mut().take(b + 1).skip(a).for_each(|x| *x = true);
    }
    Some(set)
}

fn list(set: &[bool]) -> Vec<&'static str> {
    data().versions.iter().zip(set).filter(|(_, &has)| has).map(|(v, _)| *v).collect()
}

/// The measured versions that have the keyword, or `None` if none does.
pub fn keyword(word: &[u8]) -> Option<Vec<&'static str>> {
    present(&word.to_ascii_lowercase()).map(|set| list(&set))
}

/// A used keyword that not every measured version has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    pub keyword: Vec<u8>,
    pub versions: Vec<&'static str>,
    /// indices into [`measured`], from 0
    pub first: usize,
    pub last: usize,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    pub version: &'static str,
    pub known: usize,
    pub share: f64,
}

/// Which measured versions know the keywords scripts use; add files with [`Requirements::add`].
///
/// This is evidence, not a bound: a word that is a keyword of some versions can be a name the
/// script defines in others, and from 2.3 the list iterators (`any_*`, `every_*`, ...) are made at
/// startup, not compiled in. The versions that know the most of what a script uses are where it
/// reads best.
#[derive(Clone, Debug, Default)]
pub struct Requirements {
    /// the words used that are a keyword of at least one measured version
    pub used: usize,
    /// every used keyword not in every measured version, each with where it is first used
    pub constraints: Vec<Constraint>,
    /// per measured version: how many of the used keywords it has compiled in
    pub coverage: Vec<Coverage>,
    /// the versions that know the most
    pub best: Vec<&'static str>,
    seen: HashSet<Vec<u8>>,
    known: Vec<usize>,
}

impl Requirements {
    pub fn new() -> Requirements {
        Requirements::default()
    }

    /// `pdxversions.requirements(ast, r)`.
    pub fn add(&mut self, ast: &Ast<'_>) -> &mut Self {
        let versions = measured();
        let all = versions.len();
        self.known.resize(all, 0);
        used_words(ast, &mut |word, line| {
            let word = word.to_ascii_lowercase();
            if !self.seen.insert(word.clone()) {
                return;
            }
            let Some(set) = present(&word) else { return };
            self.used += 1;
            let (mut first, mut last, mut n) = (None, 0, 0);
            for (i, &has) in set.iter().enumerate() {
                if has {
                    first.get_or_insert(i);
                    last = i;
                    n += 1;
                    self.known[i] += 1;
                }
            }
            if n < all {
                self.constraints.push(Constraint {
                    keyword: word,
                    versions: list(&set),
                    first: first.unwrap_or(0),
                    last,
                    file: ast.name.clone(),
                    line,
                });
            }
        });
        let used = self.used;
        self.coverage = versions
            .iter()
            .zip(&self.known)
            .map(|(&version, &known)| Coverage {
                version,
                known,
                share: if used > 0 { known as f64 / used as f64 } else { 1.0 },
            })
            .collect();
        let top = self.known.iter().copied().max().unwrap_or(0);
        self.best =
            versions.iter().zip(&self.known).filter(|(_, &k)| k == top).map(|(v, _)| *v).collect();
        self
    }
}

/// `pdxversions.requirements(ast)`.
pub fn requirements(ast: &Ast<'_>) -> Requirements {
    let mut r = Requirements::new();
    r.add(ast);
    r
}

/// the words a tree uses as keywords: statement keys, and the links of scope chains (keys and
/// values)
fn used_words(ast: &Ast<'_>, f: &mut dyn FnMut(&[u8], u32)) {
    let mut stack: Vec<&Node> = ast.entries.iter().rev().collect();
    while let Some(e) = stack.pop() {
        match &e.kind {
            NodeKind::Statement { key, value, .. } => {
                if let NodeKind::Value(k) = &key.kind {
                    let line = ast.tokens[k.token].line;
                    match &k.kind {
                        ValueType::Word | ValueType::Bool(_) => f(ast.text(k.token), line),
                        ValueType::Scope(links) => {
                            for link in links {
                                f(link.prefix.as_deref().unwrap_or(&link.name), line);
                            }
                        }
                        _ => {}
                    }
                }
                match value.as_deref() {
                    Some(Node { kind: NodeKind::Value(v), .. }) => {
                        if let ValueType::Scope(links) = &v.kind {
                            for prefix in links.iter().filter_map(|l| l.prefix.as_deref()) {
                                f(prefix, ast.tokens[v.token].line);
                            }
                        }
                    }
                    Some(Node { kind: NodeKind::Block { entries, .. }, .. }) => {
                        stack.extend(entries.iter().rev());
                    }
                    _ => {}
                }
            }
            NodeKind::Block { entries, .. } | NodeKind::Condition { entries, .. } => {
                stack.extend(entries.iter().rev());
            }
            _ => {}
        }
    }
}

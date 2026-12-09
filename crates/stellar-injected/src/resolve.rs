//! The game functions found in a build by their stellar-fnmatch signatures (was
//! `lua/stellar/resolve.lua` over `lua_fnmatch/bundle.lua`).
//!
//! An `Image` is the game's executable analysed by the stellar-fnmatch engine (every signature of
//! every function; a few seconds, kept in `cache\<md5>.fnx`). A `Bundle` of entries is resolved as
//! the Lua bundle did:
//!   1. each entry has alternatives, tried in order: the first one carried by the expected number
//!      of functions (`count`, default 1) wins;
//!   2. a found entry gives its functions its name, which can make the symbol-relation signatures
//!      (`s_*`) of other entries resolve, so rounds repeat until one finds nothing new.
//! None of the functions is required: each feature says what it misses.
//!
//! Addresses are `base + rva`: the module's load address in the game, the PE image base offline.

use crate::signatures::Signatures;
use std::collections::HashMap;
use std::path::PathBuf;

pub struct Image {
    inner: lua_fnmatch_engine::Image,
    pub base: u64,
    pub path: String,
    md5: String,
}

impl Image {
    /// Analyses an executable's bytes. `base`: where its functions are (default: its preferred
    /// image base). `pdb` adds names (never changes the functions); `cache`: a folder for the
    /// analysis.
    pub fn analyse(bytes: &[u8], path: &str, pdb: Option<PathBuf>, cache: Option<PathBuf>, base: Option<u64>) -> Result<Image, String> {
        let options = lua_fnmatch_engine::Options { pdb, cache_dir: cache, threads: 0 };
        let inner = lua_fnmatch_engine::Image::analyse(bytes, path, &options)?;
        let mut buf = [0u8; 64];
        // SAFETY: `inner` is a valid image and `buf` holds 64 bytes
        let n = unsafe { lua_fnmatch_engine::fnme_image_md5(&inner, buf.as_mut_ptr().cast(), buf.len()) };
        let md5 = String::from_utf8_lossy(&buf[..n.min(buf.len() - 1)]).into_owned();
        // SAFETY: as above
        let preferred = unsafe { lua_fnmatch_engine::fnme_image_preferred_base(&inner) };
        Ok(Image { inner, base: base.unwrap_or(preferred), path: path.to_string(), md5 })
    }

    pub fn open(path: &std::path::Path, pdb: Option<PathBuf>, cache: Option<PathBuf>) -> Result<Image, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        Image::analyse(&bytes, &path.to_string_lossy(), pdb, cache, None)
    }

    /// The executable of this process (`stellaris.exe`), at its load address.
    #[cfg(windows)]
    pub fn this_module(cache: Option<PathBuf>) -> Result<Image, String> {
        let (base, path) = crate::process::main_module().ok_or("cannot find the game's module")?;
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        Image::analyse(&bytes, &path.to_string_lossy(), None, cache, Some(base))
    }

    pub fn md5(&self) -> &str {
        &self.md5
    }

    pub fn count(&self) -> usize {
        self.inner.count()
    }

    pub fn has_pdb(&self) -> bool {
        // SAFETY: a valid image
        unsafe { lua_fnmatch_engine::fnme_image_has_pdb(&self.inner) != 0 }
    }

    /// A function's address and the end of its main body.
    pub fn function(&self, f: u32) -> (u64, u64) {
        let d = self.inner.function(f as usize);
        (self.base + d.rva as u64, self.base + d.end_rva as u64)
    }

    /// The function (index) whose code contains `address`.
    pub fn function_at(&self, address: u64) -> Option<u32> {
        let rva = u32::try_from(address.checked_sub(self.base)?).ok()?;
        // SAFETY: a valid image
        let f = unsafe { lua_fnmatch_engine::fnme_image_function_containing(&self.inner, rva) };
        u32::try_from(f).ok()
    }

    /// Functions whose PDB names or given name is `name`.
    pub fn find_name(&self, name: &str) -> Vec<u32> {
        self.inner.find_name(name)
    }

    /// Functions carrying every signature of `sigs`, in address order.
    pub fn find(&mut self, sigs: &[u64]) -> Vec<u32> {
        self.inner.find(sigs)
    }

    pub fn set_name(&mut self, f: u32, name: &str) -> Result<(), String> {
        self.inner.set_name(f as usize, Some(name))
    }
}

#[derive(Debug, Clone)]
pub struct Found {
    /// function indices in the image, address order
    pub functions: Vec<u32>,
    /// their addresses
    pub matches: Vec<u64>,
    pub address: u64,
    /// which alternative won (0-based)
    pub alternative: usize,
    /// the round that found it (1-based)
    pub round: usize,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// each alternative is a list of signatures that must all be on the function
    pub alternatives: Vec<Vec<u64>>,
    /// expected number of functions; None for any
    pub count: Option<usize>,
    pub found: Option<Found>,
    pub error: Option<String>,
}

impl Entry {
    pub fn new(name: &str, alternatives: Vec<Vec<u64>>) -> Entry {
        Entry { name: name.to_string(), alternatives, count: Some(1), found: None, error: None }
    }
}

/// Resolves the entries; returns the number of rounds.
pub fn run(entries: &mut [Entry], image: &mut Image) -> usize {
    let mut rounds = 0;
    let mut pending: Vec<usize> = (0..entries.len()).collect();
    loop {
        rounds += 1;
        let mut unresolved = Vec::new();
        let mut progress = false;
        for &i in &pending {
            if resolve_one(&mut entries[i], image, rounds) {
                progress = true;
            } else {
                unresolved.push(i);
            }
        }
        pending = unresolved;
        if !progress || pending.is_empty() {
            return rounds;
        }
    }
}

fn resolve_one(entry: &mut Entry, image: &mut Image, round: usize) -> bool {
    let mut reasons = Vec::new();
    let many = entry.alternatives.len() > 1;
    for (i, sig) in entry.alternatives.iter().enumerate() {
        let functions = image.find(sig);
        if entry.count.is_none_or(|c| functions.len() == c) {
            let mut matches = Vec::with_capacity(functions.len());
            for &f in &functions {
                matches.push(image.function(f).0);
                // the name makes the symbol relations of other entries resolve
                let _ = image.set_name(f, &entry.name);
            }
            entry.found = Some(Found { address: matches.first().copied().unwrap_or(0), functions, matches, alternative: i, round });
            entry.error = None;
            return true;
        }
        let reason = format!("{} functions, expected {}", functions.len(), entry.count.unwrap_or(0));
        // the Lua kept every alternative's reason; with hundreds of them, the first few say enough
        if reasons.len() < 4 {
            reasons.push(if many { format!("alternative {}: {}", i + 1, reason) } else { reason });
        }
    }
    if entry.alternatives.is_empty() {
        reasons.push("no signature".into());
    } else if entry.alternatives.len() > reasons.len() {
        reasons.push(format!("... {} alternatives in all", entry.alternatives.len()));
    }
    entry.error = Some(reasons.join("; "));
    false
}

/// Every function of `functions.tsv` (its first overload), resolved in one bundle.
pub struct Resolved {
    pub entries: Vec<Entry>,
    pub rounds: usize,
    index: HashMap<String, usize>,
}

impl Resolved {
    pub fn get(&self, name: &str) -> Option<&Found> {
        self.index.get(name).and_then(|&i| self.entries[i].found.as_ref())
    }

    /// The address of a function, if found.
    pub fn address(&self, name: &str) -> Option<u64> {
        self.get(name).map(|f| f.address)
    }

    pub fn found_count(&self) -> usize {
        self.entries.iter().filter(|e| e.found.is_some()).count()
    }
}

/// `resolve.functions(image)`.
pub fn functions(image: &mut Image) -> Resolved {
    let s = Signatures::get();
    let mut entries: Vec<Entry> = s
        .functions
        .iter()
        .map(|(name, _)| Entry::new(name, s.alternatives(name, 0).into_iter().map(|sig| vec![sig]).collect()))
        .collect();
    let rounds = run(&mut entries, image);
    let index = entries.iter().enumerate().map(|(i, e)| (e.name.clone(), i)).collect();
    Resolved { entries, rounds, index }
}

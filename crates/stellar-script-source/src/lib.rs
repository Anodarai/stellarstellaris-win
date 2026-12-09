//! The game's script files as the game reads them, parsed with [`pdxscript`]: the game directory
//! with the enabled mods over it, inline scripts expanded, scripted triggers, effects and values
//! instantiated. The port of `lua/stellar/script/source.lua`.
//!
//! ```no_run
//! use stellar_script_source::{definitions, enabled_mods, instantiate, Context, FileSystem};
//! # fn main() -> Result<(), stellar_script_source::Error> {
//! let mods = enabled_mods("C:/Users/x/Documents/Paradox Interactive/Stellaris")?;
//! let fs = FileSystem::new("C:/Games/Stellaris", &mods);
//! let files = fs.files("common/scripted_triggers", Some("txt")); // sorted relative paths
//! let tree = fs.parse("events/x.txt")?;                          // shared, cached
//! let defs = definitions(&fs, "common/scripted_triggers");
//! if let Some(def) = defs.get("is_country_type_with_subjects") {
//!     let mut cx = Context::default();
//!     let instance = instantiate(&fs, def, &[("COUNT", "1")], &mut cx)?;
//!     println!("{} entries", instance.block().len());
//! }
//! # Ok(()) }
//! ```
//!
//! A file system is the process's shared one for its mounts ([`stellar_vfs`]): listings and lookups
//! are cached there, and every parse is cached here by (file, version) until the file changes
//! (`docs/script_loading.md`). A parsed tree is then shared by everything that reads the file.
//! [`expand`] builds a new document of what it expands and leaves the one given as it is.

mod defs;
mod expand;
mod template;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use defs::{definitions, instantiate, Definition, Definitions, FileVars};
pub use expand::{expand, expand_entry, Context, ExpandedBlock};
pub use pdxscript;
pub use stellar_vfs;
pub use template::{generate, ParamBlock, Template};

use pdxscript::Document;
use stellar_vfs::{Mount, Vfs};

/// A message as the Lua gives it (bytes: it may quote the script).
#[derive(Clone, PartialEq, Eq)]
pub struct Error(pub Vec<u8>);

impl Error {
    fn new(message: impl Into<Vec<u8>>) -> Error {
        Error(message.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.0))
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error({self})")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// A mod the game loads (`source.enabled_mods`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mod {
    /// the descriptor, relative to the documents folder (`mod/x.mod`)
    pub descriptor: String,
    pub name: Option<String>,
    /// the mod's folder, with `/`
    pub path: String,
    pub archive: Option<String>,
    /// `replace_path`: the folders whose files of the mounts before are hidden
    pub replace: BTreeSet<String>,
}

static PARSES: AtomicUsize = AtomicUsize::new(0);
static CACHED: AtomicUsize = AtomicUsize::new(0);

/// `source.stats`: parses made and parses taken from the cache, in the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub parses: usize,
    pub cached: usize,
}

pub fn stats() -> Stats {
    Stats { parses: PARSES.load(Ordering::Relaxed), cached: CACHED.load(Ordering::Relaxed) }
}

struct Parsed {
    version: u64,
    tree: Result<Arc<Document>>,
}

/// A file's text and where its lines start, as [`instantiate`] reads it.
pub struct Lines {
    version: u64,
    text: Vec<u8>,
    starts: Vec<usize>,
}

impl Lines {
    /// The lines of `text`, read at `version` of its file.
    pub fn new(version: u64, text: Vec<u8>) -> Lines {
        let mut starts = vec![0];
        starts.extend(text.iter().enumerate().filter(|(_, &c)| c == b'\n').map(|(i, _)| i + 1));
        Lines { version, text, starts }
    }

    /// The version of the file this was read at.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// `table.concat(lines, "\n", first, last)` of the text's lines (1-based, `last` past the end:
    /// to the end).
    pub fn range(&self, first: u32, last: u32) -> &[u8] {
        let count = self.starts.len();
        let (first, last) = (first as usize, (last as usize).min(count));
        if first == 0 || first > last {
            return b"";
        }
        let end = if last < count { self.starts[last] - 1 } else { self.text.len() };
        &self.text[self.starts[first - 1]..end]
    }
}

struct Inner {
    game_dir: String,
    vfs: Arc<Vfs>,
    parsed: Mutex<HashMap<String, Parsed>>,
    lines: Mutex<HashMap<String, Arc<Lines>>>,
}

/// The files as the game sees them: the game directory, then each mod in load order. A file of a
/// later mod replaces the file with the same path, and a mod's `replace_path` hides the files
/// before it in that folder. Cheap to clone; one set of mounts shares one parse cache.
#[derive(Clone)]
pub struct FileSystem(Arc<Inner>);

impl fmt::Debug for FileSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FileSystem({:?}, {} mounts)", self.0.game_dir, self.0.vfs.mounts().len())
    }
}

fn registry() -> &'static Mutex<HashMap<String, FileSystem>> {
    static R: OnceLock<Mutex<HashMap<String, FileSystem>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn by_dir() -> &'static Mutex<HashMap<String, FileSystem>> {
    static R: OnceLock<Mutex<HashMap<String, FileSystem>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// `source.filesystems()`: the file systems of the game directories made so far
/// ([`FileSystem::of`]).
pub fn filesystems() -> Vec<FileSystem> {
    by_dir().lock().unwrap().values().cloned().collect()
}

impl FileSystem {
    /// `source.filesystem(game_dir, mods)`.
    pub fn new(game_dir: &str, mods: &[Mod]) -> FileSystem {
        let mut mounts = vec![Mount { path: PathBuf::from(game_dir), replace: Default::default() }];
        mounts.extend(mods.iter().map(|m| Mount {
            path: PathBuf::from(&m.path),
            replace: m.replace.iter().map(|r| r.trim_end_matches('/').replace('\\', "/")).collect(),
        }));
        let (key, vfs) = stellar_vfs::open(mounts);
        registry()
            .lock()
            .unwrap()
            .entry(key)
            .or_insert_with(|| {
                FileSystem(Arc::new(Inner {
                    game_dir: game_dir.to_string(),
                    vfs,
                    parsed: Default::default(),
                    lines: Default::default(),
                }))
            })
            .clone()
    }

    /// `source.filesystem_of(game_dir)`: the file system of a game directory, made once: the game
    /// without mods, or with the launcher's mods when `STELLAR_MODS_DIR` names the documents folder.
    pub fn of(game_dir: &str) -> FileSystem {
        if let Some(fs) = by_dir().lock().unwrap().get(game_dir) {
            return fs.clone();
        }
        let fs = match std::env::var("STELLAR_MODS_DIR") {
            Ok(docs) if !docs.is_empty() => FileSystem::game(game_dir, Some(&docs)).0,
            _ => FileSystem::new(game_dir, &[]),
        };
        by_dir().lock().unwrap().entry(game_dir.to_string()).or_insert(fs).clone()
    }

    /// `source.game_filesystem(game_dir, documents_dir)`: the game directory with the mods the
    /// launcher enabled (`None`: [`default_documents_dir`]); without them (and the message) when
    /// they cannot be read.
    pub fn game(game_dir: &str, documents_dir: Option<&str>) -> (FileSystem, Vec<Mod>, Option<Error>) {
        let default;
        let documents_dir = match documents_dir {
            Some(d) => d,
            None => {
                default = default_documents_dir();
                &default
            }
        };
        let (mods, message) = match enabled_mods(documents_dir) {
            Ok(mods) => (mods, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        (FileSystem::new(game_dir, &mods), mods, message)
    }

    /// The game directory given.
    pub fn game_dir(&self) -> &str {
        &self.0.game_dir
    }

    /// The mounts' file system: its folders, change log and watcher.
    pub fn vfs(&self) -> &Arc<Vfs> {
        &self.0.vfs
    }

    /// `fs:path(relative)`: the file the game reads for this path, with `/`.
    pub fn path(&self, relative: &str) -> Option<String> {
        self.0.vfs.path(relative).map(|p| p.to_string_lossy().replace('\\', "/"))
    }

    /// `fs:files(subdir, extension)`: the relative paths of the folder's files with the extension,
    /// to the depth the game lists the folder at ([`stellar_vfs::GAME_FOLDERS`]), sorted by byte
    /// order, a name once.
    pub fn files(&self, subdir: &str, extension: Option<&str>) -> Arc<Vec<String>> {
        self.0.vfs.list(subdir, extension, stellar_vfs::game_depth(subdir, extension))
    }

    /// `fs:read(relative)`: the text of the file the game reads for this path.
    pub fn read(&self, relative: &str) -> Result<Vec<u8>> {
        self.0.vfs.read(relative).map_err(Error::new)
    }

    /// `source.parse(fs, relative)`: the file the game reads for this path, parsed once per
    /// version of the file: the same tree for every reader.
    pub fn parse(&self, relative: &str) -> Result<Arc<Document>> {
        let version = self.0.vfs.version(relative);
        if let Some(p) = self.0.parsed.lock().unwrap().get(relative) {
            if p.version == version {
                CACHED.fetch_add(1, Ordering::Relaxed);
                return p.tree.clone();
            }
        }
        let tree = self.read(relative).and_then(|text| {
            pdxscript::parse(text, relative).map(Arc::new).map_err(|e| Error(e.message))
        });
        PARSES.fetch_add(1, Ordering::Relaxed);
        self.0.parsed.lock().unwrap().insert(relative.to_string(), Parsed { version, tree: tree.clone() });
        tree
    }

    /// The text of a file for [`instantiate`], kept until the file changes.
    pub(crate) fn lines(&self, relative: &str) -> Result<Arc<Lines>> {
        let version = self.0.vfs.version(relative);
        if let Some(l) = self.0.lines.lock().unwrap().get(relative) {
            if l.version == version {
                return Ok(l.clone());
            }
        }
        let text = self.read(relative)?;
        let lines = Arc::new(Lines::new(version, text));
        self.0.lines.lock().unwrap().insert(relative.to_string(), lines.clone());
        Ok(lines)
    }
}

/// `%USERPROFILE%/Documents/Paradox Interactive/Stellaris`.
pub fn default_documents_dir() -> String {
    let home = std::env::var("USERPROFILE").unwrap_or_default().replace('\\', "/");
    format!("{home}/Documents/Paradox Interactive/Stellaris")
}

/// Lua's `%s` in the C locale.
pub(crate) fn is_space(c: u8) -> bool {
    matches!(c, 9..=13 | 32)
}

/// The strings of `"enabled_mods": [ ... ]`, as the Lua's patterns find them:
/// `'"enabled_mods"%s*:%s*%[(.-)%]'`, then every `'"([^"]+)"'` of it.
fn enabled_list(json: &[u8]) -> Vec<&[u8]> {
    const NAME: &[u8] = b"\"enabled_mods\"";
    let skip = |mut i: usize| {
        while json.get(i).is_some_and(|&c| is_space(c)) {
            i += 1;
        }
        i
    };
    let list = (0..json.len()).filter(|&i| json[i..].starts_with(NAME)).find_map(|i| {
        let colon = skip(i + NAME.len());
        if json.get(colon) != Some(&b':') {
            return None;
        }
        let open = skip(colon + 1);
        if json.get(open) != Some(&b'[') {
            return None;
        }
        let close = open + 1 + json[open + 1..].iter().position(|&c| c == b']')?;
        Some(&json[open + 1..close])
    });
    let list = list.unwrap_or_default();
    let mut out = Vec::new();
    let mut i = 0;
    while i < list.len() {
        if list[i] == b'"' {
            if let Some(n) = list[i + 1..].iter().position(|&c| c == b'"') {
                if n > 0 {
                    out.push(&list[i + 1..i + 1 + n]);
                    i += n + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

/// `source.enabled_mods(documents_dir)`: the mods the game loads, in order, from
/// `documents_dir/dlc_load.json` (written by the launcher) and their descriptors
/// (`documents_dir/mod/*.mod`: `path`, `replace_path`).
pub fn enabled_mods(documents_dir: &str) -> Result<Vec<Mod>> {
    let json_path = format!("{documents_dir}/dlc_load.json");
    let json = std::fs::read(&json_path).map_err(|e| {
        let why = match e.kind() {
            std::io::ErrorKind::NotFound => "No such file or directory".to_string(),
            _ => e.to_string(),
        };
        Error::new(format!("{json_path}: {why}"))
    })?;
    let mut mods = Vec::new();
    // the documents folder as it is (filesystem_of would take the mods over it: this function)
    let documents = FileSystem::new(documents_dir, &[]);
    for descriptor in enabled_list(&json) {
        let descriptor = String::from_utf8_lossy(descriptor).into_owned();
        let fail = |why: &[u8]| Error([descriptor.as_bytes(), b": ", why].concat());
        let tree = documents.parse(&descriptor).map_err(|e| fail(&e.0))?;
        let mut m = Mod { descriptor: descriptor.clone(), ..Mod::default() };
        let mut path = None;
        for statement in tree.root().statements() {
            let value = statement.value.text().map(|t| String::from_utf8_lossy(t).into_owned());
            match statement.key.text {
                b"path" => path = value,
                b"archive" => m.archive = value,
                b"name" => m.name = value,
                b"replace_path" => {
                    if let Some(v) = value {
                        let v = v.replace('\\', "/");
                        m.replace.insert(v.strip_suffix('/').unwrap_or(&v).to_string());
                    }
                }
                _ => {}
            }
        }
        let Some(path) = path else {
            let why = if m.archive.is_some() { "no path (zipped mods are not read)" } else { "no path" };
            return Err(fail(why.as_bytes()));
        };
        let path = path.replace('\\', "/");
        let b = path.as_bytes();
        let absolute = b.first() == Some(&b'/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
        m.path = if absolute { path } else { format!("{documents_dir}/{path}") };
        mods.push(m);
    }
    Ok(mods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_enabled_list_as_the_lua_patterns_find_it() {
        let names = |s: &str| {
            enabled_list(s.as_bytes()).iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(names(r#"{"disabled_dlcs":[],"enabled_mods":["mod/a.mod", "mod/b.mod"]}"#), ["mod/a.mod", "mod/b.mod"]);
        assert_eq!(names(r#"{"enabled_mods" : [ ]}"#), Vec::<String>::new());
        assert_eq!(names(r#"{"x":"enabled_mods","enabled_mods":["a"]}"#), ["a"]);
        // an empty string shifts the pairing of quotes, as with gmatch
        assert_eq!(names(r#"{"enabled_mods":["","a"]}"#), [","]);
    }

    #[test]
    fn lines_as_table_concat() {
        let l = Lines { version: 0, text: b"a\nbb\n\nc".to_vec(), starts: vec![0, 2, 5, 6] };
        assert_eq!(l.range(1, 1), b"a");
        assert_eq!(l.range(2, 3), b"bb\n");
        assert_eq!(l.range(2, u32::MAX), b"bb\n\nc");
        assert_eq!(l.range(3, 2), b"");
    }
}

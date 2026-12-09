//! The game's texts, from `localisation/<language>/**/*.yml`, read in place; shared by the
//! engine and the renderer. Port of `sim/lua/engine/localisation.lua`.
//!
//! ```no_run
//! let mut loc = stellar_loc::Localisation::new();
//! loc.load_dir(std::path::Path::new("C:/Games/Stellaris"), "english");
//! assert_eq!(loc.get("FRONT_LOAD").0, "Load Game");          // $key$ references resolved
//! let raw = loc.raw("MULT_POS");                               // "§Gx$VALUE$§!", as written
//! let parts = stellar_loc::spans(&loc.get("MULT_POS").0);       // [Text { "x$VALUE$", G }]
//! ```
//!
//! The files (Paradox yml): a UTF-8 BOM, the header `l_english:`, then one ` KEY:0 "text"` per
//! line (the number is a version and may be absent), `#` comments. The text runs from the first
//! `"` to the last one on the line; `\n` is a new line and `\"` a quote.
//!
//! Which files, and which text wins (4.5.2: PdxLocalizeReadFolder, ReadLocalizationFolderHelper,
//! LocalizeAddLocalization) [V]: every .yml under localisation/ and pdx_online_assets/localisation/,
//! at every level, whose path has the language's tag (`l_english`), in name order. The files
//! outside a `replace` folder load first, and a key they define twice keeps its first text
//! ("Discarded duplicate key"); then the files with `/replace/` in their path, whose texts replace
//! any before. With the shared file system ([`FileSet`], the game's file set with its mods:
//! `stellar.script.source` over `sim/src/vfs.rs`) that is [`Localisation::load_files`]; without
//! it, [`Localisation::load_dir`] reads localisation/<language>/ of the game directory, the same
//! rules.
//!
//! In a text:
//! - `$KEY$` is another key's text (resolved by get; `$KEY|format$` too), unless KEY is not a
//!   key (a value the game fills in at run time, such as `$VALUE$`): that stays as written;
//! - `§X ... §!` colours a part (X a letter of the fonts' textcolors), kept for the renderer:
//!   [`spans`] splits a text into text and icon parts with their colour;
//! - `£icon£` is an icon;
//! - `[ ... ]` is a command the game evaluates (scopes, GetName): kept as text, except a pop
//!   job's `[job.GetName]` and the scripted localisations' `[Name]`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use crate::fxhash::FxBuild;
use crate::luastr::{contains, is_alnum, is_space, text};

const SECTION: &[u8] = "§".as_bytes(); // C2 A7
const POUND: &[u8] = "£".as_bytes(); // C2 A3

/// A file system with the game's file set (the game folder with the enabled mods over it):
/// the simulation's VFS (`RUST.vfs_list`, `fs:read`).
pub trait FileSet {
    /// The relative paths of the files with extension `ext` under `dir` (a relative folder), in the
    /// order the game reads them.
    fn list(&self, dir: &str, ext: &str) -> Vec<String>;
    /// A file's bytes, or `None`.
    fn read(&self, rel: &str) -> Option<Vec<u8>>;
}

/// The game folder alone as a [`FileSet`]: every file under it, in name order.
pub struct DirFiles<'a>(pub &'a Path);

impl FileSet for DirFiles<'_> {
    fn list(&self, dir: &str, ext: &str) -> Vec<String> {
        let mut out = Vec::new();
        list_files(&self.0.join(dir), dir, ext, &mut out);
        out.sort();
        out
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.0.join(rel)).ok()
    }
}

/// Files with extension `ext` (any case) under `path`, recursively, as `prefix/<relative path>`
/// with forward slashes.
fn list_files(path: &Path, prefix: &str, ext: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{prefix}/{name}");
        match entry.file_type() {
            Ok(t) if t.is_dir() => list_files(&entry.path(), &rel, ext, out),
            Ok(_) => {
                let dot = format!(".{ext}");
                if name.len() > dot.len() && name[name.len() - dot.len()..].eq_ignore_ascii_case(&dot) {
                    out.push(rel);
                }
            }
            Err(_) => {}
        }
    }
}

/// A part of a text: text in a colour, or an icon (`£name£`, in the colour around it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    /// Text; `colour` is the letter of the innermost `§X` open around it, if any.
    Text { text: String, colour: Option<u8> },
    /// An icon: the name between the `£`s, up to a `|`.
    Icon { icon: String, colour: Option<u8> },
}

/// The texts of one language.
#[derive(Default)]
pub struct Localisation {
    texts: HashMap<String, Box<[u8]>, FxBuild>,
    /// The language loaded (`english`).
    pub language: Option<String>,
    /// The game folder loaded from.
    pub game_dir: Option<String>,
    /// The number of files read.
    pub files: usize,
    /// The number of keys.
    pub keys: usize,
    /// The time the load took, in seconds.
    pub seconds: f64,
    /// The scripted localisations (common/scripted_loc `defined_text`, render/scripted_loc):
    /// name -> the key chosen for the current scope (set by a view from what its extract
    /// evaluated).
    pub scripted: HashMap<String, String>,
    /// name -> the `default` key of the scripted localisation.
    pub scripted_default: HashMap<String, String>,
}

/// `\` escapes: `\n` a new line, any other `\c` the character c.
fn unescape(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' && i + 1 < s.len() {
            out.push(if s[i + 1] == b'n' { b'\n' } else { s[i + 1] });
            i += 2;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// A key's character (`[%w_%.%-@']`).
fn is_key_byte(b: u8) -> bool {
    is_alnum(b) || matches!(b, b'_' | b'.' | b'-' | b'@' | b'\'')
}

/// One line ` KEY:0 "text"` -> (key, the text between the first and the last quote, escapes as
/// written), or `None` (a header, a comment, a line without a text).
fn parse_line(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut i = 0;
    while i < line.len() && is_space(line[i]) {
        i += 1;
    }
    let start = i;
    while i < line.len() && is_key_byte(line[i]) {
        i += 1;
    }
    if i == start || i >= line.len() || line[i] != b':' {
        return None;
    }
    let key = &line[start..i];
    i += 1;
    while i < line.len() && line[i].is_ascii_digit() {
        i += 1;
    }
    while i < line.len() && is_space(line[i]) {
        i += 1;
    }
    if i >= line.len() || line[i] != b'"' {
        return None;
    }
    let rest = &line[i..];
    let last = rest.iter().rposition(|&b| b == b'"')?;
    if last == 0 {
        return None;
    }
    Some((key, &rest[1..last]))
}

impl Localisation {
    /// An empty localisation (no language loaded).
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one file's text into the texts (`replace`: its texts replace those before; else a
    /// key keeps its first text); returns the number of texts it set.
    pub fn read_text(&mut self, data: impl AsRef<[u8]>, replace: bool) -> usize {
        let data = data.as_ref();
        let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
        let mut n = 0;
        for line in data.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let Some((key, value)) = parse_line(line) else { continue };
            let key = text(key.to_vec());
            if replace || !self.texts.contains_key(&key) {
                self.texts.insert(key, unescape(value).into_boxed_slice());
                n += 1;
            }
        }
        self.keys = self.texts.len();
        n
    }

    /// The game's file set for `language` from a [`FileSet`] (the files with the language's
    /// tag under localisation/ and pdx_online_assets/localisation/, the replace folders' last);
    /// returns the number of keys.
    pub fn load_files(&mut self, fs: &dyn FileSet, game_dir: &str, language: &str) -> usize {
        let t0 = Instant::now();
        let tag = format!("l_{language}");
        let (mut normal, mut replace) = (Vec::new(), Vec::new());
        for dir in ["localisation", "pdx_online_assets/localisation"] {
            for rel in fs.list(dir, "yml") {
                if rel.contains(&tag) {
                    if rel.contains("/replace/") { replace.push(rel) } else { normal.push(rel) }
                }
            }
        }
        self.texts.clear();
        for rel in &normal {
            if let Some(data) = fs.read(rel) {
                self.read_text(&data, false);
            }
        }
        for rel in &replace {
            if let Some(data) = fs.read(rel) {
                self.read_text(&data, true);
            }
        }
        self.finish(game_dir, language, normal.len() + replace.len(), t0)
    }

    /// Every .yml under `<game_dir>/localisation/<language>`, in name order with the replace
    /// folders' last (the Lua's reading without the shared file system); returns the number of
    /// keys.
    pub fn load_dir(&mut self, game_dir: &Path, language: &str) -> usize {
        let t0 = Instant::now();
        let base = game_dir.to_string_lossy().replace('\\', "/");
        let dir = format!("{base}/localisation/{language}");
        let mut files = Vec::new();
        list_files(Path::new(&dir), &dir, "yml", &mut files);
        files.sort_by(|a, b| {
            let (ra, rb) = (a.contains("/replace/"), b.contains("/replace/"));
            ra.cmp(&rb).then_with(|| a.as_bytes().cmp(b.as_bytes()))
        });
        self.texts.clear();
        for path in &files {
            if let Ok(data) = std::fs::read(path) {
                self.read_text(&data, path.contains("/replace/"));
            }
        }
        self.finish(&base, language, files.len(), t0)
    }

    fn finish(&mut self, game_dir: &str, language: &str, files: usize, t0: Instant) -> usize {
        self.language = Some(language.to_string());
        self.game_dir = Some(game_dir.to_string());
        self.files = files;
        self.keys = self.texts.len();
        self.seconds = t0.elapsed().as_secs_f64();
        self.keys
    }

    /// Whether `key` has a text.
    pub fn has(&self, key: &str) -> bool {
        self.texts.contains_key(key)
    }

    /// The text as the file writes it, as bytes.
    pub fn raw_bytes(&self, key: &str) -> Option<&[u8]> {
        self.texts.get(key).map(|t| &t[..])
    }

    /// The text as the file writes it.
    pub fn raw(&self, key: &str) -> Option<Cow<'_, str>> {
        self.raw_bytes(key).map(String::from_utf8_lossy)
    }

    /// Every key, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.texts.keys().map(String::as_str)
    }

    /// `key`'s text with its references resolved; the key itself if there is none (as the game
    /// shows a missing key), and whether it was found.
    pub fn get(&self, key: &str) -> (String, bool) {
        match self.texts.get(key) {
            Some(t) => (text(self.resolve_bytes(t, 0)), true),
            None => (key.to_string(), false),
        }
    }

    /// A text with its `$KEY$` references (to a depth of 8), its pop jobs' `[job.GetName]` and
    /// its `[Name]` scripted localisations (the key whose trigger holds, else the default)
    /// resolved; keys and names that are neither stay.
    pub fn resolve(&self, text_in: &str) -> String {
        text(self.resolve_bytes(text_in.as_bytes(), 0))
    }

    /// [`Localisation::resolve`] on bytes.
    pub fn resolve_bytes(&self, s: &[u8], depth: usize) -> Vec<u8> {
        if depth > 8 {
            return s.to_vec();
        }
        let mut s: Cow<[u8]> = Cow::Borrowed(s);
        if s.contains(&b'$') {
            s = Cow::Owned(self.resolve_refs(&s, depth));
        }
        if s.contains(&b'[') {
            let jobs = self.resolve_jobs(&s, depth);
            s = Cow::Owned(self.resolve_scripted(&jobs, depth));
        }
        s.into_owned()
    }

    /// `gsub("%$([^$\n]+)%$", ...)`: `$KEY$` and `$KEY|format$` with KEY a key -> its text.
    fn resolve_refs(&self, s: &[u8], depth: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            if s[i] == b'$' {
                let mut j = i + 1;
                while j < s.len() && s[j] != b'$' && s[j] != b'\n' {
                    j += 1;
                }
                if j > i + 1 && j < s.len() && s[j] == b'$' {
                    let reference = &s[i + 1..j];
                    let key = if reference[0] == b'|' {
                        reference
                    } else {
                        reference.split(|&b| b == b'|').next().unwrap_or(reference)
                    };
                    match std::str::from_utf8(key).ok().and_then(|k| self.texts.get(k)) {
                        Some(t) => out.extend(self.resolve_bytes(t, depth + 1)),
                        None => out.extend_from_slice(&s[i..=j]),
                    }
                    i = j + 1;
                    continue;
                }
            }
            out.push(s[i]);
            i += 1;
        }
        out
    }

    /// `gsub("%[([%w_]+)%.(Get%w+)%]", ...)`: a pop job's commands (CPopJobType:
    /// `[technician.GetName]`, `.GetNamePlural`, `.GetIcon`): its name keys job_X / job_X_plural,
    /// its icon £job_X£ [I: the swappable names (a gestalt's or a swap_type's) not chosen].
    fn resolve_jobs(&self, s: &[u8], depth: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            if s[i] == b'[' {
                if let Some((job, cmd, end)) = job_command(s, i) {
                    let key = format!("job_{}", String::from_utf8_lossy(job));
                    let replaced = self.texts.get(&key).and_then(|t| match cmd {
                        b"GetName" => Some(self.resolve_bytes(t, depth + 1)),
                        b"GetNamePlural" => {
                            let plural = self.texts.get(&format!("{key}_plural")).unwrap_or(t);
                            Some(self.resolve_bytes(plural, depth + 1))
                        }
                        b"GetIcon" => Some([POUND, key.as_bytes(), POUND].concat()),
                        _ => None,
                    });
                    match replaced {
                        Some(r) => out.extend(r),
                        None => out.extend_from_slice(&s[i..end]),
                    }
                    i = end;
                    continue;
                }
            }
            out.push(s[i]);
            i += 1;
        }
        out
    }

    /// `gsub("%[([%w_]+)%]", ...)`: a scripted localisation's `[Name]` -> the chosen key's text.
    fn resolve_scripted(&self, s: &[u8], depth: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            if s[i] == b'[' {
                let mut j = i + 1;
                while j < s.len() && (is_alnum(s[j]) || s[j] == b'_') {
                    j += 1;
                }
                if j > i + 1 && j < s.len() && s[j] == b']' {
                    let name = String::from_utf8_lossy(&s[i + 1..j]);
                    let key = self.scripted.get(name.as_ref()).or_else(|| self.scripted_default.get(name.as_ref()));
                    match key.and_then(|k| self.texts.get(k)) {
                        Some(t) => out.extend(self.resolve_bytes(t, depth + 1)),
                        None => out.extend_from_slice(&s[i..=j]),
                    }
                    i = j + 1;
                    continue;
                }
            }
            out.push(s[i]);
            i += 1;
        }
        out
    }

    /// A text without its colour codes and icons.
    pub fn plain(&self, text_in: &str) -> String {
        plain(text_in)
    }
}

/// `[job.GetX]` at `i` -> (job, GetX, the position after `]`).
fn job_command(s: &[u8], i: usize) -> Option<(&[u8], &[u8], usize)> {
    let mut j = i + 1;
    while j < s.len() && (is_alnum(s[j]) || s[j] == b'_') {
        j += 1;
    }
    if j == i + 1 || j >= s.len() || s[j] != b'.' {
        return None;
    }
    let job = &s[i + 1..j];
    let c = j + 1;
    if !s[c..].starts_with(b"Get") {
        return None;
    }
    let mut k = c + 3;
    while k < s.len() && is_alnum(s[k]) {
        k += 1;
    }
    if k == c + 3 || k >= s.len() || s[k] != b']' {
        return None;
    }
    Some((job, &s[c..k], k + 1))
}

/// A text split at its colour codes (`§X` opens a colour, `§!` closes the innermost) and icons.
pub fn spans(text_in: &str) -> Vec<Span> {
    spans_bytes(text_in.as_bytes())
}

/// [`spans`] on bytes.
pub fn spans_bytes(s: &[u8]) -> Vec<Span> {
    raw_spans(s)
        .into_iter()
        .map(|(icon, bytes, colour)| {
            if icon {
                Span::Icon { icon: text(bytes), colour }
            } else {
                Span::Text { text: text(bytes), colour }
            }
        })
        .collect()
}

/// The spans as bytes: (is an icon, its bytes, its colour).
fn raw_spans(s: &[u8]) -> Vec<(bool, Vec<u8>, Option<u8>)> {
    let mut out = Vec::new();
    let mut stack: Vec<u8> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let flush = |buf: &mut Vec<u8>, out: &mut Vec<(bool, Vec<u8>, Option<u8>)>, colour: Option<u8>| {
        if !buf.is_empty() {
            out.push((false, std::mem::take(buf), colour));
        }
    };
    let n = s.len();
    let mut i = 0;
    while i < n {
        let two = &s[i..(i + 2).min(n)];
        if two == SECTION {
            flush(&mut buf, &mut out, stack.last().copied());
            match s.get(i + 2) {
                Some(b'!') => {
                    stack.pop();
                }
                Some(&code) => stack.push(code),
                None => {}
            }
            i += 3;
        } else if two == POUND {
            match crate::luastr::find(s, POUND, i + 2) {
                Some(j) => {
                    flush(&mut buf, &mut out, stack.last().copied());
                    let inner = &s[i + 2..j];
                    let icon = inner.split(|&b| b == b'|').next().unwrap_or(inner);
                    out.push((true, icon.to_vec(), stack.last().copied()));
                    i = j + 2;
                }
                None => {
                    buf.extend_from_slice(two);
                    i += 2;
                }
            }
        } else {
            buf.push(s[i]);
            i += 1;
        }
    }
    flush(&mut buf, &mut out, stack.last().copied());
    out
}

/// A text without colour codes and icons.
pub fn plain(text_in: &str) -> String {
    text(plain_bytes(text_in.as_bytes()))
}

/// [`plain`] on bytes: the text parts of the spans, joined.
pub fn plain_bytes(s: &[u8]) -> Vec<u8> {
    if !contains(s, SECTION) && !contains(s, POUND) {
        return s.to_vec();
    }
    raw_spans(s).into_iter().filter(|(icon, _, _)| !icon).flat_map(|(_, b, _)| b).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loc(lines: &str) -> Localisation {
        let mut l = Localisation::new();
        l.read_text(lines.as_bytes(), false);
        l
    }

    #[test]
    fn reads_lines() {
        let l = loc("\u{feff}l_english:\n KEY:0 \"A \\\"quoted\\\" text\"\n OTHER: \"x\" # note\n bad line\n KEY:1 \"second\"\n");
        assert_eq!(l.raw("KEY").unwrap(), "A \"quoted\" text");
        assert_eq!(l.raw("OTHER").unwrap(), "x");
        assert_eq!(l.keys, 2);
    }

    #[test]
    fn resolves() {
        let mut l = loc(" A:0 \"see $B$ and $VALUE$ and $B|Y$\"\n B:0 \"bee\"\n job_miner:0 \"Miner\"\n S:0 \"[N] [miner.GetName] [miner.GetIcon]\"\n");
        assert_eq!(l.get("A").0, "see bee and $VALUE$ and bee");
        l.scripted_default.insert("N".into(), "B".into());
        assert_eq!(l.get("S").0, "bee Miner £job_miner£");
        assert_eq!(l.get("MISSING"), ("MISSING".to_string(), false));
    }

    #[test]
    fn splits_spans() {
        let s = spans("a§Gb£pop£§Yc§!d§!e");
        assert_eq!(
            s,
            vec![
                Span::Text { text: "a".into(), colour: None },
                Span::Text { text: "b".into(), colour: Some(b'G') },
                Span::Icon { icon: "pop".into(), colour: Some(b'G') },
                Span::Text { text: "c".into(), colour: Some(b'Y') },
                Span::Text { text: "d".into(), colour: Some(b'G') },
                Span::Text { text: "e".into(), colour: None },
            ]
        );
        assert_eq!(plain("a§Gb£pop|1£§!c"), "abc");
    }
}

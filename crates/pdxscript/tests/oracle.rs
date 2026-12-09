//! The oracle: this crate against the Lua library it replaces, run in LuaJIT.
//!
//!   cargo test --release --test oracle -- --nocapture
//!
//! * `PDXSCRIPT_LUA`: the Lua library's folder (default: `../../lib/stellar-lua-pdxscript`; the
//!   tests are skipped without it)
//! * `STELLARIS_DIR`: the game's folder: every .txt, .gui, .gfx and .asset file in it
//! * `PDXSCRIPT_SAVES`: a folder of saves (searched recursively for .sav; a save's `gamestate` and
//!   `meta` are compared): the largest save of each folder, the largest `PDXSCRIPT_SAVE_LIMIT`
//!   (default 3) of those, and the smallest save. Texts under 40 MB also go through the lexer, the
//!   reader and the ast. A late-game gamestate needs several GB in the Lua library.
//! * `PDXSCRIPT_FUZZ`: random texts per fuzz test (default 20000)

#[path = "oracle/dump.rs"]
mod dump;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Table, Value};

struct Oracle {
    lua: Lua,
    module: Table,
}

fn library() -> Option<PathBuf> {
    let dir = std::env::var_os("PDXSCRIPT_LUA").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/stellar-lua-pdxscript")
    });
    dir.join("pdxscript.lua").exists().then_some(dir)
}

impl Oracle {
    fn new() -> Option<Oracle> {
        let Some(dir) = library() else {
            eprintln!("skipped: no Lua library (set PDXSCRIPT_LUA)");
            return None;
        };
        // ffi: dump.lua reads the bits of doubles
        let lua = unsafe { Lua::unsafe_new() };
        let dir = dir.to_string_lossy().replace('\\', "/");
        lua.load(format!("package.path = [[{dir}/?.lua;]] .. package.path")).exec().unwrap();
        let module: Table = lua
            .load(include_str!("oracle/dump.lua"))
            .set_name("@dump.lua")
            .eval()
            .unwrap();
        Some(Oracle { lua, module })
    }

    fn text(&self, bytes: &[u8]) -> Value {
        Value::String(self.lua.create_string(bytes).unwrap())
    }

    fn version(&self, v: Option<&str>) -> Value {
        v.map_or(Value::Nil, |v| self.text(v.as_bytes()))
    }

    fn call(&self, function: &str, args: impl IntoIterator<Item = Value>) -> Vec<Vec<u8>> {
        let f: Function = self.module.get(function).unwrap();
        let out: MultiValue = f
            .call(args.into_iter().collect::<MultiValue>())
            .unwrap_or_else(|e| panic!("{function}: {e}"));
        out.into_iter()
            .map(|v| match v {
                Value::String(s) => s.as_bytes().to_vec(),
                other => panic!("{function} returned {other:?}"),
            })
            .collect()
    }

    fn one(&self, function: &str, args: impl IntoIterator<Item = Value>) -> Vec<u8> {
        self.call(function, args).remove(0)
    }
}

/// where two dumps first differ
fn difference(lua: &[u8], rust: &[u8]) -> String {
    let at = lua.iter().zip(rust).position(|(a, b)| a != b).unwrap_or(lua.len().min(rust.len()));
    let around = |x: &[u8]| {
        let from = at.saturating_sub(150);
        String::from_utf8_lossy(&x[from.min(x.len())..(at + 150).min(x.len())]).into_owned()
    };
    format!(
        "at byte {at} (Lua {} bytes, Rust {})\n--- Lua ---\n{}\n--- Rust ---\n{}",
        lua.len(),
        rust.len(),
        around(lua),
        around(rust)
    )
}

#[derive(Default)]
struct Failures {
    count: usize,
    first: Vec<String>,
}

impl Failures {
    fn check(&mut self, lua: &[u8], rust: &[u8], what: impl Fn() -> String) {
        if lua != rust {
            self.count += 1;
            if self.first.len() < 8 {
                self.first.push(format!("{}\n{}", what(), difference(lua, rust)));
            }
        }
    }

    fn assert(&self, title: &str) {
        assert!(self.count == 0, "{title}: {} differences\n\n{}", self.count, self.first.join("\n\n"));
    }
}

// the fuzzers ---------------------------------------------------------------------------------------

struct Random(u64);

impl Random {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn text(&mut self, fragments: &[&[u8]], longest: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..self.next(longest) {
            out.extend_from_slice(fragments[self.next(fragments.len())]);
        }
        out
    }
}

const SCRIPT: &[&[u8]] = &[
    b"{", b"}", b"=", b"==", b"!=", b"<", b">", b"<=", b">=", b"?=", b"?", b"!", b"\"", b"\\", b"#",
    b";", b"(", b")", b",", b"[", b"]", b"[[", b"[[!", b"[[P]", b"@", b"@[", b"@\\[", b"$", b"|",
    b".", b":", b"-", b"+", b"%", b"*", b"/", b" ", b" ", b" ", b" ", b"\n", b"\n", b"\r", b"\t",
    b"\x0b", b"\0", b"\xff", b"\xef\xbb\xbf", b"a", b"b", b"x", b"y_1", b"1", b"2.5", b"yes", b"no",
    b"hsv", b"rgb", b"inline_script", b"not", b"NOT", b"name", b"limit", b"shut", b"x_op", b"x_gt",
    b"\xc3\xa9", b"@x", b"@y = ", b"@x = ", b"@z = @x ", b"= {", b" = { ", b" } ", b"a = 1 ",
    b"2200.01.01", b"owner?", b"event_target:t.leader?", b"$P|1$", b"@[ x + 1 ]", b"@[ x / 0 ]",
    b"@g", b"@text", b"@[g]", b"if",
];

fn fuzz_count() -> usize {
    std::env::var("PDXSCRIPT_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000)
}

const VERSIONS: &[Option<&str>] = &[
    None,
    Some("1.0.0"),
    Some("1.2.5"),
    Some("2.0.0"),
    Some("2.8.1"),
    Some("3.12.5"),
    Some("4.3.3"),
];

#[test]
fn fuzz_parse_and_write() {
    let Some(o) = Oracle::new() else { return };
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut failures = Failures::default();
    let n = fuzz_count() * 5;
    let (mut errors, mut warned) = (0, 0);
    for i in 0..n {
        let text = random.text(SCRIPT, 40);
        let lua = o.call("parse", [o.text(&text), o.text(b"f.txt")]);
        let (tree, written) = dump::parse(&text, "f.txt");
        errors += tree.starts_with(b"E ") as usize;
        warned += tree.windows(3).any(|w| w == b"\nW ") as usize;
        let what = || format!("case {i}: {:?}", String::from_utf8_lossy(&text));
        failures.check(&lua[0], &tree, what);
        failures.check(&lua[1], &written, what);
        let unescaped = o.one("unescape", [o.text(&text)]);
        failures.check(&unescaped, &pdxscript::unescape(&text), what);
    }
    println!("fuzz parse/write: {n} texts ({errors} errors, {warned} with warnings), {} differences", failures.count);
    failures.assert("parse");
}

#[test]
fn fuzz_lexer() {
    let Some(o) = Oracle::new() else { return };
    let mut random = Random(0x1234_5678_9ABC_DEF1);
    let mut failures = Failures::default();
    let n = fuzz_count();
    for i in 0..n {
        let text = random.text(SCRIPT, 30);
        let version = VERSIONS[i % VERSIONS.len()];
        for (lookup, math) in [(false, false), (true, true)] {
            let lua = o.one(
                "tokenize",
                [o.text(&text), o.version(version), Value::Boolean(lookup), Value::Boolean(math)],
            );
            let rust = dump::tokenize(&text, version, lookup, math);
            failures.check(&lua, &rust, || {
                format!("case {i} {version:?} lookup {lookup}: {:?}", String::from_utf8_lossy(&text))
            });
        }
    }
    println!("fuzz lexer: {n} texts x 2, {} differences", failures.count);
    failures.assert("lexer");
}

#[test]
fn fuzz_reader() {
    let Some(o) = Oracle::new() else { return };
    let mut random = Random(0xDEAD_BEEF_CAFE_F00D);
    let mut failures = Failures::default();
    let n = fuzz_count();
    for i in 0..n {
        let text = random.text(SCRIPT, 30);
        let version = VERSIONS[i % VERSIONS.len()];
        for (lookup, globals, callback) in [(false, false, false), (true, true, false), (false, true, true)] {
            let lua = o.one(
                "read",
                [
                    o.text(&text),
                    o.version(version),
                    o.text(b"f.txt"),
                    Value::Boolean(lookup),
                    Value::Boolean(globals),
                    Value::Boolean(callback),
                ],
            );
            let rust = dump::read(&text, version, "f.txt", lookup, globals, callback);
            failures.check(&lua, &rust, || {
                format!("case {i} {version:?} lookup {lookup}: {:?}", String::from_utf8_lossy(&text))
            });
        }
    }
    println!("fuzz reader: {n} texts x 3 (one with the inline_script callback), {} differences", failures.count);
    failures.assert("reader");
}

#[test]
fn fuzz_ast() {
    let Some(o) = Oracle::new() else { return };
    let mut random = Random(0x0BAD_5EED_1357_9BDF);
    let mut failures = Failures::default();
    let n = fuzz_count();
    // the ast's messages quote the text: keep it UTF-8
    let fragments: Vec<&[u8]> =
        SCRIPT.iter().copied().filter(|f| std::str::from_utf8(f).is_ok()).collect();
    for i in 0..n {
        let text = random.text(&fragments, 30);
        let version = VERSIONS[i % VERSIONS.len()];
        let lookup = i % 2 == 0;
        let lua = o.one(
            "ast",
            [o.text(&text), o.version(version), o.text(b"f.txt"), Value::Boolean(lookup)],
        );
        // the reader raising in Lua leaves the ast without its diagnostics
        let rust = dump::ast(&text, version, "f.txt", lookup);
        failures.check(&lua, &rust, || {
            format!("case {i} {version:?}: {:?}", String::from_utf8_lossy(&text))
        });
    }
    println!("fuzz ast: {n} texts, {} differences", failures.count);
    failures.assert("ast");
}

#[test]
fn fuzz_math() {
    let Some(o) = Oracle::new() else { return };
    const FRAGMENTS: &[&[u8]] = &[
        b"0", b"1", b"2", b"3", b"7", b"9", b"00", b".", b"-", b"-", b"+", b"*", b"/", b"%", b"(",
        b")", b"|", b" ", b"x", b"y", b"z", b"big", b"low", b"empty", b"dash", b"dots", b"nul",
        b"huge", b"idy", b"idx", b"unknown", b"@", b"_", b"$", b"\0", b"\xc3\xa9", b"100000",
        b"0.00001", b"92233720368547", b"92233720368548", b"9223372036854775807", b"3037000500",
        b"1000000000000", b"2147483", b"0.5", b"0.999", b"16777217", b"1.0000001", b"123456.789",
    ];
    let versions = [None, Some("2.3.0"), Some("3.12.5"), Some("4.3.3"), Some("4.5.1")];
    let mut random = Random(0xFEED_FACE_8765_4321);
    let mut failures = Failures::default();
    let n = fuzz_count() * 5;
    let mut crashes = 0;
    for i in 0..n {
        let expr = random.text(FRAGMENTS, 14);
        let version = versions[i % versions.len()];
        let lua = o.one("math", [o.text(&expr), o.version(version), o.text(b" file: f line: 1")]);
        let rust = dump::math(&expr, version, b" file: f line: 1");
        crashes += !rust.windows(10).any(|w| w == b"\ncrash nil") as usize;
        failures.check(&lua, &rust, || {
            format!("case {i} {version:?}: {:?}", String::from_utf8_lossy(&expr))
        });
    }
    println!("fuzz math: {n} expressions ({crashes} crashing the game), {} differences", failures.count);
    failures.assert("math");
}

#[test]
fn versions_and_keywords() {
    let Some(o) = Oracle::new() else { return };
    let mut failures = Failures::default();
    let mut versions: Vec<Option<&str>> = vec![None];
    versions.extend(pdxscript::versions::measured().iter().map(|v| Some(*v)));
    versions.extend(
        ["0.9", "1.0", "1.5", "2.0.1", "2.2", "2.6.0", "2.8.1", "3.0", "3.8.4", "3.9.1", "4.6.1", "5.0", "x"]
            .map(Some),
    );
    for &version in &versions {
        let lua = o.one("profiles", [o.version(version)]);
        failures.check(&lua, &dump::profiles(version), || format!("profiles {version:?}"));
    }
    let data = include_str!("../data/keywords.tsv");
    let words = data.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').next());
    let mut n = 0;
    for word in words.chain(["Every_Owned_Pop", "no_such_keyword"]) {
        let lua = o.one("keyword", [o.text(word.as_bytes())]);
        let rust = pdxscript::versions::keyword(word.as_bytes()).map_or_else(|| "nil".into(), |v| v.join(","));
        failures.check(&lua, rust.as_bytes(), || format!("keyword {word}"));
        n += 1;
    }
    println!("{} versions' profiles, {n} keywords, {} differences", versions.len(), failures.count);
    failures.assert("versions");
}

// the game's files and the saves ----------------------------------------------------------------

fn files_under(dir: &Path, extensions: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            files_under(&path, extensions, out);
        } else if path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| extensions.iter().any(|y| x.eq_ignore_ascii_case(y)))
        {
            out.push(path);
        }
    }
}

#[derive(Default)]
struct Counts {
    files: usize,
    bytes: usize,
    errors: usize,
    warnings: usize,
}

/// the tree, the warnings or the error, and the written text; with `all`, the lexer, reader and ast
fn compare(o: &Oracle, text: &[u8], name: &str, all: bool, f: &mut Failures, c: &mut Counts) {
    let lua = o.call("parse", [o.text(text), o.text(name.as_bytes())]);
    let (tree, written) = dump::parse(text, name);
    f.check(&lua[0], &tree, || format!("{name}: tree"));
    f.check(&lua[1], &written, || format!("{name}: write"));
    c.files += 1;
    c.bytes += text.len();
    if tree.starts_with(b"E ") {
        c.errors += 1;
    } else if let Ok(doc) = pdxscript::parse(text, name) {
        c.warnings += doc.warnings().len();
    }
    if all {
        let lua = o.one(
            "tokenize",
            [o.text(text), Value::Nil, Value::Boolean(false), Value::Boolean(true)],
        );
        f.check(&lua, &dump::tokenize(text, None, false, true), || format!("{name}: lexer"));
        let lua = o.one(
            "read",
            [o.text(text), Value::Nil, o.text(name.as_bytes()), Value::Boolean(false), Value::Boolean(false)],
        );
        f.check(&lua, &dump::read(text, None, name, false, false, false), || format!("{name}: reader"));
        if text.windows(13).any(|w| w.eq_ignore_ascii_case(b"inline_script")) {
            let lua = o.one(
                "read",
                [o.text(text), Value::Nil, o.text(name.as_bytes()), Value::Boolean(false), Value::Boolean(false), Value::Boolean(true)],
            );
            f.check(&lua, &dump::read(text, None, name, false, false, true), || format!("{name}: reader callback"));
        }
        if std::str::from_utf8(text).is_ok() {
            let lua = o.one(
                "ast",
                [o.text(text), Value::Nil, o.text(name.as_bytes()), Value::Boolean(false)],
            );
            f.check(&lua, &dump::ast(text, None, name, false), || format!("{name}: ast"));
        }
    }
}

#[test]
fn game_files() {
    let Some(dir) = std::env::var_os("STELLARIS_DIR").map(PathBuf::from) else {
        eprintln!("skipped: STELLARIS_DIR is not set");
        return;
    };
    let Some(o) = Oracle::new() else { return };
    let started = Instant::now();
    let mut files = Vec::new();
    files_under(&dir, &["txt", "gui", "gfx", "asset"], &mut files);
    files.sort();
    let mut failures = Failures::default();
    let (mut script, mut other) = (Counts::default(), Counts::default());
    // an older version's reading of a part of them
    let mut old = 0;
    const FOLDERS: &[&str] =
        &["common", "events", "map", "prescripted_countries", "flags", "interface", "gfx"];
    for (i, path) in files.iter().enumerate() {
        let name = path.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/");
        let text = std::fs::read(path).unwrap();
        let top = name.split('/').next().unwrap_or("");
        let counts = if name.contains('/') && FOLDERS.contains(&top) { &mut script } else { &mut other };
        compare(&o, &text, &name, true, &mut failures, counts);
        if i % 20 == 0 {
            old += 1;
            for version in ["1.2.5", "2.8.1"] {
                let lua = o.one(
                    "read",
                    [o.text(&text), o.text(version.as_bytes()), o.text(name.as_bytes()), Value::Boolean(false), Value::Boolean(false)],
                );
                failures.check(&lua, &dump::read(&text, Some(version), &name, false, false, false), || {
                    format!("{name}: reader {version}")
                });
                if std::str::from_utf8(&text).is_ok() {
                    let lua = o.one(
                        "ast",
                        [o.text(&text), o.text(version.as_bytes()), o.text(name.as_bytes()), Value::Boolean(false)],
                    );
                    failures.check(&lua, &dump::ast(&text, Some(version), &name, false), || {
                        format!("{name}: ast {version}")
                    });
                }
            }
        }
        if i % 200 == 0 {
            o.call_collect();
        }
    }
    for (what, c) in [("script folders", &script), ("other text files", &other)] {
        println!(
            "game {what}: {} files, {:.1} MB, {} parse errors (the same message), {} warnings",
            c.files,
            c.bytes as f64 / 1e6,
            c.errors,
            c.warnings
        );
    }
    println!(
        "compared: tree, write, lexer, reader, ast; {old} files as 1.2.5 and 2.8.1 too; {} differences; {:.0} s",
        failures.count,
        started.elapsed().as_secs_f64()
    );
    failures.assert("game files");
}

impl Oracle {
    fn call_collect(&self) {
        let f: Function = self.module.get("collect").unwrap();
        f.call::<()>(()).unwrap();
    }
}

#[test]
fn saves() {
    let Some(dir) = std::env::var_os("PDXSCRIPT_SAVES").map(PathBuf::from) else {
        eprintln!("skipped: PDXSCRIPT_SAVES is not set");
        return;
    };
    let Some(o) = Oracle::new() else { return };
    let limit: usize =
        std::env::var("PDXSCRIPT_SAVE_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let mut files = Vec::new();
    files_under(&dir, &["sav"], &mut files);
    // one save per campaign folder (its largest), the largest first; then the smallest save of all
    let size = |p: &PathBuf| std::fs::metadata(p).map_or(0, |m| m.len());
    files.sort_by_key(|p| std::cmp::Reverse(size(p)));
    let smallest = files.last().cloned();
    let mut seen = std::collections::HashSet::new();
    files.retain(|p| seen.insert(p.parent().map(Path::to_path_buf)));
    files.truncate(limit);
    files.extend(smallest.filter(|p| !files.contains(p)));
    let mut failures = Failures::default();
    let mut counts = Counts::default();
    let started = Instant::now();
    for path in &files {
        println!("{}", path.strip_prefix(&dir).unwrap_or(path).display());
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        for member in ["meta", "gamestate"] {
            let mut text = Vec::new();
            zip.by_name(member).unwrap().read_to_end(&mut text).unwrap();
            // the other layers too on the smaller texts
            let all = text.len() < 40_000_000;
            compare(&o, &text, member, all, &mut failures, &mut counts);
            // what the crate writes parses to a tree that writes the same
            let written = pdxscript::parse(&text[..], member).map(|d| d.write()).unwrap_or_default();
            let again = pdxscript::parse(&written[..], member).map(|d| d.write()).unwrap_or_default();
            failures.check(&written, &again, || format!("{member}: written twice"));
            o.call_collect();
        }
    }
    println!(
        "saves: {} saves ({} texts, {:.0} MB), {} parse errors, {} warnings, {} differences; {:.0} s",
        files.len(),
        counts.files,
        counts.bytes as f64 / 1e6,
        counts.errors,
        counts.warnings,
        failures.count,
        started.elapsed().as_secs_f64()
    );
    failures.assert("saves");
}

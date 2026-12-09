//! The oracle: this crate against `lua/stellar/script/source.lua`, run in LuaJIT with the
//! simulation's `RUST.vfs_*` as the simulation runs it.
//!
//!   cargo_msvc.cmd test --release --test oracle -- --nocapture --test-threads=1
//!
//! * `STELLARIS_DIR`: the game's folder (the game tests are skipped without it)
//! * `SCRIPT_SOURCE_DOCS`: the documents folder with `dlc_load.json` (default: the user's)
//! * `SCRIPT_SOURCE_WORKSHOP`: a folder of mods, all mounted at once for a third run (default: the
//!   Steam workshop folder beside the game; `0` to skip it)
//! * `SCRIPT_SOURCE_FUZZ`: random cases per fuzz test (default 20000)
//!
//! The Lua files are `../../lua` and `../../lib/stellar-lua-pdxscript` (the submodule).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use mlua::{Function, Lua, Table, Value as Lv};
use stellar_script_source as src;
use stellar_script_source::pdxscript::{self, Block, Entry, Value};
use src::{Context, Definitions, ExpandedBlock, FileSystem, Template};

// the Lua side ----------------------------------------------------------------------------------

struct Oracle {
    lua: Lua,
    m: Table,
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

impl Oracle {
    /// `plain`: without `RUST.vfs_*`, as the library runs outside the simulation
    fn new(plain: bool) -> Oracle {
        // ffi: source.lua's plain listing
        let lua = unsafe { Lua::unsafe_new() };
        let root = repository().to_string_lossy().replace('\\', "/");
        assert!(
            Path::new(&root).join("lib/stellar-lua-pdxscript/pdxscript.lua").exists(),
            "the lib/stellar-lua-pdxscript submodule is not checked out"
        );
        lua.load(format!(
            "package.path = [[{root}/lua/?.lua;{root}/lib/stellar-lua-pdxscript/?.lua;]] .. package.path"
        ))
        .exec()
        .unwrap();
        if !plain {
            let rust = lua.create_table().unwrap();
            src::stellar_vfs::register(&lua, &rust).unwrap();
            lua.globals().set("RUST", rust).unwrap();
        }
        let m: Table = lua.load(include_str!("oracle/dump.lua")).set_name("@dump.lua").eval().unwrap();
        Oracle { lua, m }
    }

    fn string(&self, b: &[u8]) -> Lv {
        Lv::String(self.lua.create_string(b).unwrap())
    }

    fn list<'a>(&self, items: impl IntoIterator<Item = &'a [u8]>) -> Lv {
        Lv::Table(self.lua.create_sequence_from(items.into_iter().map(|b| self.string(b))).unwrap())
    }

    fn call(&self, function: &str, args: Vec<Lv>) -> Vec<u8> {
        let f: Function = self.m.get(function).unwrap();
        let out: Lv = f
            .call(mlua::MultiValue::from_iter(args))
            .unwrap_or_else(|e| panic!("{function}: {e}"));
        match out {
            Lv::String(s) => s.as_bytes().to_vec(),
            Lv::Nil => Vec::new(),
            other => panic!("{function} returned {other:?}"),
        }
    }
}

// the Rust side's dumps -------------------------------------------------------------------------

fn s(out: &mut Vec<u8>, x: &[u8]) {
    out.extend_from_slice(format!("{}:", x.len()).as_bytes());
    out.extend_from_slice(x);
}

fn opt_s(out: &mut Vec<u8>, x: Option<&[u8]>) {
    match x {
        Some(x) => s(out, x),
        None => out.extend_from_slice(b"nil"),
    }
}

fn tok(out: &mut Vec<u8>, t: pdxscript::Token<'_>) {
    out.extend_from_slice(if t.quoted { b" q" } else { b" u" });
    s(out, t.text);
    out.extend_from_slice(format!("@{}", t.line).as_bytes());
}

fn dump(out: &mut Vec<u8>, b: Block<'_>, origins: Option<&ExpandedBlock>) {
    let last = b.last().map_or("nil".to_string(), |l| l.to_string());
    out.extend_from_slice(format!("{{{},{last},", b.line()).as_bytes());
    opt_s(out, b.tag());
    for (i, e) in b.iter().enumerate() {
        match e {
            Entry::Statement(st) => {
                out.extend_from_slice(format!("\nS{} {}", st.line, st.op.as_str()).as_bytes());
                tok(out, st.key);
                match st.value {
                    Value::Token(t) => tok(out, t),
                    Value::Block(v) => dump(out, v, origins),
                }
            }
            Entry::Token(t) => {
                out.extend_from_slice(b"\nT");
                tok(out, t);
            }
            Entry::Condition(c) => {
                out.extend_from_slice(if c.negated { b"\nC1" } else { b"\nC0" });
                s(out, c.param);
                dump(out, c.body, origins);
            }
            Entry::Block(v) => {
                out.extend_from_slice(b"\nB");
                dump(out, v, origins);
            }
        }
        if let Some(o) = origins.and_then(|o| o.inline(b, i)) {
            out.extend_from_slice(b" ~");
            s(out, o);
        }
    }
    out.extend_from_slice(b"\n}");
}

fn errors_of(out: &mut Vec<u8>, errors: &[src::Error]) {
    for e in errors {
        out.extend_from_slice(b"\nX ");
        s(out, &e.0);
    }
}

fn mods_dump(documents: &str) -> Vec<u8> {
    match src::enabled_mods(documents) {
        Err(e) => [b"E ", &e.0[..]].concat(),
        Ok(mods) => {
            let mut out = Vec::new();
            for m in mods {
                out.extend_from_slice(b"\nmod ");
                s(&mut out, m.descriptor.as_bytes());
                opt_s(&mut out, m.name.as_deref().map(str::as_bytes));
                s(&mut out, m.path.as_bytes());
                opt_s(&mut out, m.archive.as_deref().map(str::as_bytes));
                for r in &m.replace {
                    out.push(b' ');
                    s(&mut out, r.as_bytes());
                }
            }
            out
        }
    }
}

fn parse_dump(fs: &FileSystem, rel: &str) -> Vec<u8> {
    match fs.parse(rel) {
        Err(e) => [b"E ", &e.0[..]].concat(),
        Ok(doc) => {
            let mut out = Vec::new();
            dump(&mut out, doc.root(), None);
            out
        }
    }
}

fn definitions_dump(d: &Definitions) -> Vec<u8> {
    let mut out = Vec::new();
    let sorted: BTreeMap<&[u8], &src::Definition> = d.iter().map(|x| (x.name.as_slice(), x)).collect();
    for (name, x) in sorted {
        out.extend_from_slice(b"\nD ");
        s(&mut out, name);
        s(&mut out, x.file.as_bytes());
        opt_s(&mut out, x.path.as_deref().map(str::as_bytes));
        let last = if x.last == u32::MAX { "huge".to_string() } else { x.last.to_string() };
        out.extend_from_slice(format!(" {} {last} ", x.line).as_bytes());
        dump(&mut out, x.block(), None);
    }
    errors_of(&mut out, &d.errors);
    let vars: BTreeMap<&str, &src::FileVars> = d.vars.iter().map(|(f, v)| (f.as_str(), v)).collect();
    for (file, v) in vars {
        out.extend_from_slice(b"\nF ");
        s(&mut out, file.as_bytes());
        match v {
            None => out.extend_from_slice(b" false"),
            Some(v) => {
                for (k, v) in v.iter().collect::<BTreeMap<_, _>>() {
                    out.push(b' ');
                    s(&mut out, k);
                    s(&mut out, v);
                }
            }
        }
    }
    out
}

fn template_dump(out: &mut Vec<u8>, t: &Template) {
    out.extend_from_slice(b"\ntext ");
    s(out, &t.text);
    for b in &t.blocks {
        out.extend_from_slice(format!("\nP {} {} ", b.first, b.last).as_bytes());
        s(out, &b.name);
        if b.negated {
            out.push(b'!');
        }
        s(out, &t.text[b.content.clone()]);
    }
}

type Args = Vec<(Vec<u8>, Vec<u8>)>;

fn flat(args: &Args) -> impl Iterator<Item = &[u8]> {
    args.iter().flat_map(|(k, v)| [k.as_slice(), v.as_slice()])
}

/// the instance, as `M.instantiate`; whether it parsed
fn instance_dump(fs: &FileSystem, def: &src::Definition, args: &Args, location: Option<&[u8]>, template: bool) -> (Vec<u8>, bool) {
    let mut cx = Context { location, ..Context::default() };
    let result = src::instantiate(fs, def, args, &mut cx);
    let mut out = Vec::new();
    if template {
        template_dump(&mut out, def.template(fs).unwrap());
        out.push(b'\n');
    }
    let ok = result.is_ok();
    match &result {
        Ok(x) => dump(&mut out, x.block(), Some(x)),
        Err(e) => {
            out.extend_from_slice(b"E ");
            out.extend_from_slice(&e.0);
        }
    }
    errors_of(&mut out, &cx.errors);
    (out, ok)
}

fn expansion_dump(fs: &FileSystem, block: Block<'_>, location: &str) -> (Vec<u8>, bool) {
    let mut cx = Context::at(location.as_bytes());
    let x = src::expand(fs, block, &mut cx);
    let mut out = Vec::new();
    match &x {
        None => out.extend_from_slice(b"same"),
        Some(x) => dump(&mut out, x.block(), Some(x)),
    }
    errors_of(&mut out, &cx.errors);
    for file in &cx.used {
        out.extend_from_slice(b"\nU ");
        s(&mut out, file.as_bytes());
    }
    (out, x.is_some())
}

// the comparing ---------------------------------------------------------------------------------

#[derive(Default)]
struct Tally {
    compared: BTreeMap<&'static str, usize>,
    different: usize,
    first: Vec<String>,
}

fn difference(lua: &[u8], rust: &[u8]) -> String {
    let at = lua.iter().zip(rust).position(|(a, b)| a != b).unwrap_or(lua.len().min(rust.len()));
    let around = |x: &[u8]| {
        let from = at.saturating_sub(200);
        String::from_utf8_lossy(&x[from.min(x.len())..(at + 200).min(x.len())]).into_owned()
    };
    format!(
        "at byte {at} (Lua {} bytes, Rust {})\n--- Lua ---\n{}\n--- Rust ---\n{}",
        lua.len(),
        rust.len(),
        around(lua),
        around(rust)
    )
}

impl Tally {
    fn check(&mut self, kind: &'static str, lua: &[u8], rust: &[u8], what: impl Fn() -> String) {
        *self.compared.entry(kind).or_default() += 1;
        if lua != rust {
            self.different += 1;
            if self.first.len() < 8 {
                self.first.push(format!("{kind}: {}\n{}", what(), difference(lua, rust)));
            }
        }
    }

    fn done(&self, title: &str) {
        let counts: Vec<String> = self.compared.iter().map(|(k, n)| format!("{n} {k}")).collect();
        println!("{title}: {}; {} differences", counts.join(", "), self.different);
        assert!(self.different == 0, "{title}:\n\n{}", self.first.join("\n\n"));
    }
}

// fuzzing ---------------------------------------------------------------------------------------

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

fn fuzz_count() -> usize {
    std::env::var("SCRIPT_SOURCE_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000)
}

const TEMPLATE: &[&[u8]] = &[
    b"[", b"]", b"[[", b"[[!", b"!", b"$", b"|", b"\\", b"\"", b"#", b"@", b"@[", b"\n", b" ", b" ",
    b"\t", b"\r", b"A", b"B", b"P", b"1", b"=", b"{", b"}", b"$A$", b"$B|2$", b"[[P]", b"[[ ! P]",
    b"\\[", b"\\]", b"\\$", b"\"[[!A] x ]\"", b"@[ x ]", b"# c ]\n",
];

#[test]
fn fuzz_templates() {
    let o = Oracle::new(false);
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut t = Tally::default();
    for i in 0..fuzz_count() * 5 {
        let text = random.text(TEMPLATE, 30);
        let mut args: Args = Vec::new();
        for _ in 0..random.next(4) {
            let name: &[u8] = [&b"A"[..], b"B", b"P", b"", b"his", b"x"][random.next(6)];
            args.push((name.to_vec(), random.text(TEMPLATE, 4)));
        }
        let lua = o.call("template", vec![o.string(&text), o.list(flat(&args))]);
        let template = Template::new(&text);
        let mut rust = Vec::new();
        template_dump(&mut rust, &template);
        rust.extend_from_slice(b"\ngenerated ");
        s(&mut rust, &src::generate(&template, &args));
        t.check("templates generated", &lua, &rust, || format!("case {i}: {:?} {args:?}", String::from_utf8_lossy(&text)));
    }
    t.done("fuzz templates");
}

fn scratch(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("stellar-script-source-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.to_string_lossy().replace('\\', "/")
}

fn put(root: &str, rel: &str, text: impl AsRef<[u8]>) {
    let p = Path::new(root).join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

const SCRIPT: &[&[u8]] = &[
    b"{ ", b"} ", b"= ", b"< ", b"a ", b"b ", b"x ", b"1 ", b"\n", b"\n", b"# c\n", b"\"q\" ",
    b"[[P] ", b"[[!A] ", b"] ", b"$A$", b"$B|1$", b"$P$ ", b"= { ", b"} ", b"k = v ", b"@v = 3 ",
    b"@[ 1 + 2 ] ", b"rgb ", b"inline_script = s0 ", b"inline_script = s1 ", b"INLINE_Script = ",
    b"inline_script = { script = s2 A = 1 B = { c = d } } ", b"inline_script = { script = s0 P = \"x = {\" } ",
    b"inline_script = missing ", b"inline_script = { A = 1 } ", b"script = s1 ",
];

fn whole(random: &mut Random, depth: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..random.next(5) {
        match random.next(9) {
            0 if depth < 3 => {
                out.extend_from_slice(b"k = {\n");
                out.extend(whole(random, depth + 1));
                out.extend_from_slice(b"}\n");
            }
            1 if depth < 3 => {
                out.extend_from_slice(b"list = { { ");
                out.extend(whole(random, depth + 1));
                out.extend_from_slice(b"} }\n");
            }
            2 => out.extend_from_slice(format!("inline_script = s{}\n", random.next(4)).as_bytes()),
            3 => out.extend_from_slice(
                format!("inline_script = {{\n script = s{}\n A = {}\n B = {{ y = $A$ }}\n}}\n", random.next(4), random.next(9)).as_bytes(),
            ),
            4 => out.extend_from_slice(b"c = $A$\n"),
            5 => out.extend_from_slice(b"[[P] p = $P|2$ ]\n"),
            6 => out.extend_from_slice(b"@x = 5\n"),
            _ => out.extend_from_slice(format!("v{} = {}\n", random.next(5), random.next(100)).as_bytes()),
        }
    }
    out
}

/// Script `i` may only call scripts after it (s3 does not exist): two calls of itself in each
/// would expand to 2^32 entries, in the Lua and here.
fn acyclic(mut text: Vec<u8>, i: usize) -> Vec<u8> {
    for at in 0..text.len().saturating_sub(1) {
        if text[at] == b's' && (b'0'..=b'3').contains(&text[at + 1]) {
            let j = (text[at + 1] - b'0') as usize;
            if j <= i {
                text[at + 1] = b'0' + (i + 1) as u8;
            }
        }
    }
    text
}

/// Random inline scripts, definitions and callers: the expansion (with its origins, errors and the
/// scripts read), definitions and instances.
#[test]
fn fuzz_files() {
    let o = Oracle::new(false);
    let mut random = Random(0x1234_5678_9ABC_DEF1);
    let mut t = Tally::default();
    let rounds = fuzz_count() / 20;
    for round in 0..rounds {
        let game = scratch(&format!("fuzz{round}"));
        // every other round: text that mostly does not parse
        let any = round % 2 == 1;
        let text = |random: &mut Random| if any { random.text(SCRIPT, 25) } else { whole(random, 0) };
        let mut sources = Vec::new();
        for i in 0..3 {
            let x = acyclic(text(&mut random), i);
            put(&game, &format!("common/inline_scripts/s{i}.txt"), &x);
            sources.push(x);
        }
        let mut file = Vec::new();
        for i in 0..4 {
            file.extend_from_slice(format!("d{} = {{\n", i % 3).as_bytes());
            file.extend(text(&mut random));
            file.extend_from_slice(b"\n}\n");
            if random.next(3) == 0 {
                file.extend_from_slice(b"@top = 1 stray\n");
            }
        }
        put(&game, "common/scripted_effects/a.txt", &file);
        let second = text(&mut random);
        put(&game, "common/scripted_effects/b.txt", &second);
        o.call("open", vec![o.string(game.as_bytes())]);
        let fs = FileSystem::new(&game, &[]);
        let what = || {
            let shown: Vec<_> = sources.iter().chain([&file, &second]).map(|x| String::from_utf8_lossy(x).into_owned()).collect();
            format!("round {round}: {shown:#?}")
        };
        for rel in ["common/scripted_effects/a.txt", "common/scripted_effects/b.txt", "common/inline_scripts/s0.txt"] {
            let rust = parse_dump(&fs, rel);
            t.check("parses", &o.call("parse", vec![o.string(rel.as_bytes())]), &rust, what);
            let Ok(doc) = fs.parse(rel) else { continue };
            let (rust, _) = expansion_dump(&fs, doc.root(), &format!("file: {rel}"));
            t.check("expanded files", &o.call("expand_file", vec![o.string(rel.as_bytes())]), &rust, what);
        }
        let dir = "common/scripted_effects";
        let defs = src::definitions(&fs, dir);
        t.check("definitions", &o.call("definitions", vec![o.string(dir.as_bytes())]), &definitions_dump(&defs), what);
        for def in &defs {
            let (rust, _) = expansion_dump(&fs, def.block(), &format!("file: {}", def.file));
            let lua = o.call("expand_def", vec![o.string(dir.as_bytes()), o.string(&def.name)]);
            t.check("expanded definitions", &lua, &rust, what);
            for args in [vec![], vec![("A".into(), "7".into()), ("P".into(), "q = { w".into())]] {
                let args: Args = args;
                let location: Option<&[u8]> = (!args.is_empty()).then_some(b"file: x line: 2");
                let (rust, _) = instance_dump(&fs, def, &args, location, true);
                let lua = o.call(
                    "instantiate",
                    vec![
                        o.string(dir.as_bytes()),
                        o.string(&def.name),
                        o.list(flat(&args)),
                        location.map_or(Lv::Nil, |l| o.string(l)),
                        Lv::Boolean(true),
                    ],
                );
                t.check("instances", &lua, &rust, what);
            }
        }
        let _ = std::fs::remove_dir_all(&game);
    }
    t.done("fuzz files");
}

/// Hand-written cases: mods over a game, the override rules, the launcher's files and their errors.
#[test]
fn mods_and_overrides() {
    let game = scratch("game");
    let docs = scratch("docs");
    let mod_a = scratch("mod_a");
    for (root, rel, text) in [
        (&game, "common/x/a.txt", "a = { from = game }"),
        (&game, "common/x/b.txt", "b = { from = game }"),
        (&game, "common/x/Z.txt", "z = { }"),
        (&game, "common/x/sub/c.txt", "c = { }"),
        (&game, "common/y/old.txt", "old = { }"),
        (&game, "common/terraform/deep/er/t.txt", "t = { }"),
        (&game, "common/inline_scripts/self.txt", "x = 1 inline_script = self"),
        (&game, "common/inline_scripts/dir/p.txt", "p = $P$ q = \"$Q$\"\ninline_script = {\nscript = self\n}\n"),
        (&game, "common/scripted_triggers/00.txt", "@v = 1\nt = {\n inline_script = {\n  script = dir/p\n  P = $A$\n  Q = {\n   deep = yes\n  }\n }\n}\nu = { [[A] x = { ] } }\n"),
        (&game, "common/scripted_triggers/01.txt", "u = { y = 1 }\nbad = {\n"),
        (&mod_a, "common/x/a.txt", "a = { from = mod }"),
        (&mod_a, "common/x/m.TXT", "m = { }"),
        (&mod_a, "common/y/new.txt", "new = { }"),
        (&docs, "mod/b/common/x/b.txt", "b = { from = b }"),
    ] {
        put(root, rel, text);
    }
    put(&docs, "mod/a.mod", format!("name=\"A\"\npath=\"{}\"\nreplace_path=\"common\\\\y/\"\nsupported_version=\"v4\"\n", mod_a.replace('/', "\\")));
    put(&docs, "mod/b.mod", "name = \"B\"\npath = \"mod/b\"\ntags = { x }\n");
    put(&docs, "mod/zip.mod", "name=\"Z\"\narchive=\"z.zip\"\n");
    put(&docs, "mod/none.mod", "name=\"N\"\n");
    put(&docs, "mod/broken.mod", "name = {");
    put(&docs, "mod/odd.mod", "path = x }}} = ");

    let mut t = Tally::default();
    let o = Oracle::new(false);
    let plain = Oracle::new(true);
    let lists = [
        r#"{"enabled_mods":["mod/a.mod","mod/b.mod"],"disabled_dlcs":[]}"#,
        r#"{"disabled_dlcs":[]}"#,
        r#"{"enabled_mods" :
            ["mod/zip.mod"]}"#,
        r#"{"enabled_mods":["mod/none.mod"]}"#,
        r#"{"enabled_mods":["mod/missing.mod"]}"#,
        r#"{"enabled_mods":["mod/broken.mod"]}"#,
        r#"{"enabled_mods":["mod/odd.mod"]}"#,
    ];
    for json in lists {
        put(&docs, "dlc_load.json", json);
        // the descriptors are read again for each list
        FileSystem::new(&docs, &[]).vfs().invalidate(None);
        let lua = o.call("enabled_mods", vec![o.string(docs.as_bytes())]);
        t.check("mod lists", &lua, &mods_dump(&docs), || json.to_string());
    }
    let missing = format!("{docs}/nowhere");
    let lua = o.call("enabled_mods", vec![o.string(missing.as_bytes())]);
    t.check("mod lists", &lua, &mods_dump(&missing), || "no dlc_load.json".to_string());

    put(&docs, "dlc_load.json", lists[0]);
    FileSystem::new(&docs, &[]).vfs().invalidate(None);
    o.call("open", vec![o.string(game.as_bytes()), o.string(docs.as_bytes())]);
    plain.call("open", vec![plain.string(game.as_bytes()), plain.string(docs.as_bytes())]);
    let (fs, mods, message) = FileSystem::game(&game, Some(&docs));
    assert!(message.is_none() && mods.len() == 2, "{message:?} {mods:?}");
    for dir in ["common/x", "common/y", "common/x/sub", "common/terraform", "common/nothing", "common"] {
        for ext in [Some("txt"), None] {
            let rust = fs.files(dir, ext).join("\n").into_bytes();
            let mut args = vec![o.string(dir.as_bytes())];
            args.extend(ext.map(|e| o.string(e.as_bytes())));
            t.check("file lists", &o.call("files", args), &rust, || dir.to_string());
            // the library's own listing (no VFS) agrees where the game lists one level
            if src::stellar_vfs::game_depth(dir, ext) == 0 {
                let mut args = vec![plain.string(dir.as_bytes())];
                args.extend(ext.map(|e| plain.string(e.as_bytes())));
                t.check("file lists without the VFS", &plain.call("files", args), &rust, || dir.to_string());
            }
        }
    }
    for rel in ["common/x/a.txt", "common/x/b.txt", "common/x/m.TXT", "common/y/old.txt", "common/y/new.txt", "common/x/sub/c.txt", "common/x/none.txt"] {
        let rust = fs.path(rel).unwrap_or_else(|| "nil".into()).into_bytes();
        t.check("paths", &o.call("path", vec![o.string(rel.as_bytes())]), &rust, || rel.to_string());
        t.check("paths without the VFS", &plain.call("path", vec![plain.string(rel.as_bytes())]), &rust, || rel.to_string());
        t.check("parses", &o.call("parse", vec![o.string(rel.as_bytes())]), &parse_dump(&fs, rel), || rel.to_string());
    }
    let dir = "common/scripted_triggers";
    let defs = src::definitions(&fs, dir);
    t.check("definitions", &o.call("definitions", vec![o.string(dir.as_bytes())]), &definitions_dump(&defs), || dir.to_string());
    assert!(defs.get("u").is_some() && defs.get("t").is_some());
    for def in &defs {
        for args in [vec![], vec![("A".to_string().into_bytes(), b"1".to_vec())]] {
            let (rust, _) = instance_dump(&fs, def, &args, Some(b"file: here"), true);
            let lua = o.call(
                "instantiate",
                vec![o.string(dir.as_bytes()), o.string(&def.name), o.list(flat(&args)), o.string(b"file: here"), Lv::Boolean(true)],
            );
            t.check("instances", &lua, &rust, || String::from_utf8_lossy(&def.name).into_owned());
        }
    }
    t.done("mods and overrides");
    for d in [game, docs, mod_a] {
        let _ = std::fs::remove_dir_all(d);
    }
}

// the game ----------------------------------------------------------------------------------------

const SCRIPTED: [&str; 3] = ["common/scripted_triggers", "common/scripted_effects", "common/script_values"];

/// The `$NAME$` and parameter blocks of a template: what a call could give.
fn parameters(t: &Template) -> BTreeSet<Vec<u8>> {
    let mut names: BTreeSet<Vec<u8>> = t.blocks.iter().map(|b| b.name.clone()).collect();
    let mut parts = t.text.split(|&c| c == b'$');
    parts.next();
    while let (Some(inside), Some(_)) = (parts.next(), parts.next()) {
        names.insert(inside.split(|&c| c == b'|').next().unwrap_or_default().to_vec());
    }
    names.retain(|n| !n.is_empty() && n.len() < 80);
    names
}

/// The arguments the scripts themselves give: `name = { P = v }` and `value:name|P|v|`.
fn calls(root: Block<'_>, names: &HashMap<Vec<u8>, usize>, out: &mut Vec<BTreeSet<Args>>) {
    let value_call = |text: &[u8], out: &mut Vec<BTreeSet<Args>>| {
        let Some(at) = text.windows(6).position(|w| w == b"value:") else { return };
        let parts: Vec<&[u8]> = text[at + 6..].split(|&c| c == b'|').collect();
        let Some(&i) = names.get(parts[0]) else { return };
        let args: Args = parts[1..]
            .chunks(2)
            .filter(|c| !c[0].is_empty())
            .map(|c| (c[0].to_vec(), c.get(1).copied().unwrap_or_default().to_vec()))
            .collect();
        out[i].insert(args);
    };
    let mut stack = vec![root];
    while let Some(b) = stack.pop() {
        for e in b {
            match e {
                Entry::Statement(st) => match st.value {
                    Value::Block(v) => {
                        stack.push(v);
                        if let Some(&i) = names.get(st.key.text) {
                            let args: Args = v
                                .statements()
                                .map(|p| {
                                    let value = match p.value {
                                        Value::Token(t) => t.text.to_vec(),
                                        Value::Block(b) => b.write(),
                                    };
                                    (p.key.text.to_vec(), value)
                                })
                                .collect();
                            out[i].insert(args);
                        }
                    }
                    Value::Token(t) => value_call(t.text, out),
                },
                Entry::Token(t) => value_call(t.text, out),
                Entry::Block(v) => stack.push(v),
                Entry::Condition(c) => stack.push(c.body),
            }
        }
    }
}

fn is_script(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    [".txt", ".gui", ".gfx", ".asset", ".mod"].iter().any(|e| lower.ends_with(e))
}

fn game_dir() -> Option<String> {
    let d = std::env::var("STELLARIS_DIR").ok()?.replace('\\', "/");
    let d = d.trim_end_matches('/').to_string();
    Path::new(&d).join("common").is_dir().then_some(d)
}

/// Everything of one file system: the lists of every folder, every parse, the definitions of
/// every `common/` folder, every expansion and every instance.
fn compare_game(title: &str, game: &str, documents: Option<&str>) {
    let start = Instant::now();
    let o = Oracle::new(false);
    let mut t = Tally::default();
    let mut args = vec![o.string(game.as_bytes())];
    args.extend(documents.map(|d| o.string(d.as_bytes())));
    o.call("open", args);
    let fs = match documents {
        None => FileSystem::new(game, &[]),
        Some(d) => {
            t.check("mod lists", &o.call("enabled_mods", vec![o.string(d.as_bytes())]), &mods_dump(d), || d.to_string());
            let (fs, mods, message) = FileSystem::game(game, Some(d));
            assert!(message.is_none(), "{message:?}");
            println!("{title}: {} mods", mods.len());
            fs
        }
    };

    // every folder's list, then every file in one
    let mut folders = vec![String::new()];
    folders.extend(fs.vfs().dirs(""));
    let mut files: BTreeSet<String> = BTreeSet::new();
    for dir in &folders {
        for ext in [None, Some("txt"), Some("gui"), Some("gfx"), Some("asset"), Some("yml"), Some("dds")] {
            let list = fs.files(dir, ext);
            if ext.is_some() && list.is_empty() {
                continue;
            }
            let mut args = vec![o.string(dir.as_bytes())];
            args.extend(ext.map(|e| o.string(e.as_bytes())));
            t.check("file lists", &o.call("files", args), list.join("\n").as_bytes(), || format!("{dir} {ext:?}"));
            files.extend(list.iter().cloned());
        }
    }

    // every file's path and parse
    let scripts: Vec<&String> = files.iter().filter(|f| is_script(f)).collect();
    for rel in &files {
        let rust = fs.path(rel).unwrap_or_else(|| "nil".into()).into_bytes();
        t.check("paths", &o.call("path", vec![o.string(rel.as_bytes())]), &rust, || rel.to_string());
    }
    for rel in scripts.iter().map(|s| s.as_str()).chain(["common/no_such_file.txt"]) {
        t.check("parses", &o.call("parse", vec![o.string(rel.as_bytes())]), &parse_dump(&fs, rel), || rel.to_string());
    }

    // definitions of every common folder, and every definition and file expanded
    let mut common: Vec<String> = fs.vfs().dirs("common");
    common.retain(|d| !fs.files(d, Some("txt")).is_empty() && !d.starts_with("common/inline_scripts"));
    let mut scripted: Vec<Definitions> = Vec::new();
    let mut expanded = 0;
    for dir in &common {
        let defs = src::definitions(&fs, dir);
        t.check("definitions folders", &o.call("definitions", vec![o.string(dir.as_bytes())]), &definitions_dump(&defs), || dir.clone());
        for def in &defs {
            let (rust, changed) = expansion_dump(&fs, def.block(), &format!("file: {}", def.file));
            expanded += changed as usize;
            let lua = o.call("expand_def", vec![o.string(dir.as_bytes()), o.string(&def.name)]);
            t.check("definition blocks expanded", &lua, &rust, || format!("{dir} {}", String::from_utf8_lossy(&def.name)));
        }
    }
    let mut expanded_files = 0;
    let mut entries = 0;
    for rel in scripts.iter().filter(|r| r.starts_with("common/") || r.starts_with("events/")) {
        let Ok(doc) = fs.parse(rel) else { continue };
        let (rust, changed) = expansion_dump(&fs, doc.root(), &format!("file: {rel}"));
        expanded_files += changed as usize;
        t.check("files expanded", &o.call("expand_file", vec![o.string(rel.as_bytes())]), &rust, || rel.to_string());
        // one entry at a time, as engine.modifiers expands
        if changed && entries < 400 {
            for (i, e) in doc.root().iter().enumerate().take(4) {
                entries += 1;
                let mut cx = Context::default();
                let location = format!("file: {rel}");
                cx.location = Some(location.as_bytes());
                let mut rust = Vec::new();
                match src::expand_entry(&fs, e, &mut cx) {
                    None => rust.extend_from_slice(b"same"),
                    Some(x) => dump(&mut rust, x.block(), Some(&x)),
                }
                errors_of(&mut rust, &cx.errors);
                let lua = o.call("expand_entry", vec![o.string(rel.as_bytes()), Lv::Integer(i as i64 + 1)]);
                t.check("entries expanded", &lua, &rust, || format!("{rel} #{i}"));
            }
        }
    }

    // every scripted trigger, effect and value: no arguments, each parameter, all of them, and
    // every set of arguments the scripts call it with
    for dir in SCRIPTED {
        let defs = src::definitions(&fs, dir);
        o.call("definitions", vec![o.string(dir.as_bytes())]);
        scripted.push(defs);
    }
    let mut instances = 0;
    let mut failed = 0;
    let mut called = 0;
    for (dir, defs) in SCRIPTED.iter().zip(&scripted) {
        let names: HashMap<Vec<u8>, usize> = defs.iter().enumerate().map(|(i, d)| (d.name.clone(), i)).collect();
        let mut by_scripts: Vec<BTreeSet<Args>> = vec![BTreeSet::new(); defs.len()];
        for rel in scripts.iter().filter(|r| r.starts_with("common/") || r.starts_with("events/")) {
            if let Ok(doc) = fs.parse(rel) {
                calls(doc.root(), &names, &mut by_scripts);
            }
        }
        for (i, def) in defs.iter().enumerate() {
            let params = def.template(&fs).map(parameters).unwrap_or_default();
            let mut sets: BTreeSet<Args> = std::mem::take(&mut by_scripts[i]);
            called += sets.len();
            if !params.is_empty() {
                sets.insert(params.iter().map(|p| (p.clone(), b"yes".to_vec())).collect());
                for p in params.iter().take(12) {
                    sets.insert(vec![(p.clone(), b"x".to_vec())]);
                }
            }
            sets.insert(Vec::new());
            for (n, args) in sets.iter().enumerate() {
                let location = format!("file: scripted {n} at file: events/x.txt line: 3");
                let location = (n % 2 == 0).then_some(location.as_bytes());
                let (rust, ok) = instance_dump(&fs, def, args, location, n == 0);
                let lua = o.call(
                    "instantiate",
                    vec![
                        o.string(dir.as_bytes()),
                        o.string(&def.name),
                        o.list(flat(args)),
                        location.map_or(Lv::Nil, |l| o.string(l)),
                        Lv::Boolean(n == 0),
                    ],
                );
                instances += 1;
                failed += !ok as usize;
                t.check("instances", &lua, &rust, || {
                    format!("{dir} {} {:?}", String::from_utf8_lossy(&def.name), args)
                });
            }
        }
        println!("{title}: {dir}: {} definitions", defs.len());
    }
    println!(
        "{title}: {} folders, {} files ({} script), {expanded} definition blocks and {expanded_files} files changed by expansion, \
         {instances} instances ({called} argument sets from the scripts, {failed} errors alike); {:.0} s",
        folders.len(),
        files.len(),
        scripts.len(),
        start.elapsed().as_secs_f64()
    );
    t.done(title);
}

#[test]
fn game_without_mods() {
    let Some(game) = game_dir() else {
        eprintln!("skipped: set STELLARIS_DIR");
        return;
    };
    compare_game("vanilla", &game, None);
}

#[test]
fn game_with_launcher_mods() {
    let Some(game) = game_dir() else {
        eprintln!("skipped: set STELLARIS_DIR");
        return;
    };
    let docs = std::env::var("SCRIPT_SOURCE_DOCS").unwrap_or_else(|_| src::default_documents_dir());
    if !Path::new(&docs).join("dlc_load.json").is_file() {
        eprintln!("skipped: no {docs}/dlc_load.json");
        return;
    }
    compare_game("launcher mods", &game, Some(&docs));
}

/// Every mod of the workshop folder at once, through a documents folder made for them: far more
/// script, inline scripts and parameter blocks than the launcher's list.
#[test]
fn game_with_workshop_mods() {
    let Some(game) = game_dir() else {
        eprintln!("skipped: set STELLARIS_DIR");
        return;
    };
    let workshop = std::env::var("SCRIPT_SOURCE_WORKSHOP")
        .unwrap_or_else(|_| format!("{game}/../../workshop/content/281990"));
    let Ok(dir) = std::fs::read_dir(&workshop) else {
        eprintln!("skipped: no workshop folder {workshop}");
        return;
    };
    let mut mods: Vec<PathBuf> = dir.flatten().map(|e| e.path()).filter(|p| p.join("descriptor.mod").is_file()).collect();
    mods.sort();
    if mods.is_empty() {
        eprintln!("skipped: no mods in {workshop}");
        return;
    }
    let docs = scratch("workshop-docs");
    let mut names = Vec::new();
    for (i, m) in mods.iter().enumerate() {
        let mut text = std::fs::read(m.join("descriptor.mod")).unwrap();
        let path = m.to_string_lossy().replace('\\', "/");
        text.extend_from_slice(format!("\npath=\"{path}\"\n").as_bytes());
        // a descriptor that does not parse would end the list: its path alone
        if pdxscript::parse(text.clone(), "x").is_err() {
            text = format!("path=\"{path}\"\n").into_bytes();
        }
        put(&docs, &format!("mod/{i}.mod"), text);
        names.push(format!("\"mod/{i}.mod\""));
    }
    put(&docs, "dlc_load.json", format!("{{\"enabled_mods\":[{}]}}", names.join(",")));
    compare_game("workshop mods", &game, Some(&docs));
    let _ = std::fs::remove_dir_all(&docs);
}

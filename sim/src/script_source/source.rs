//! `stellar.script.source` (was `lua/stellar/script/source.lua`) on Lua tables: the file systems,
//! the parse cache, the definitions, an instance of a scripted trigger, effect or value, and
//! `expand` (in `expand.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, UserData, Value};
use stellar_script_source::{default_documents_dir, enabled_mods, Lines, Template};
use stellar_vfs::{game_depth, Vfs};

use super::expand::{expand_block, Cx};

/// A definition's template, kept on the definition (`def.template`).
struct TemplateBox(Template);
impl UserData for TemplateBox {}

/// One Lua state's `stellar.script.source`: what the Lua module kept in its upvalues.
pub(crate) struct Source {
    /// the metatable of a file system: `__index` has `path`, `files` and `read`
    meta: Table,
    /// the file systems made for a game directory (`filesystem_of`)
    by_dir: Table,
    /// `source.stats`
    stats: Table,
    /// the texts of the files `instantiate` reads definitions from, by path
    lines: RefCell<HashMap<String, Rc<Lines>>>,
}

fn lossy(s: &mlua::String) -> String {
    s.to_string_lossy().to_string()
}

/// The shared file system of an `fs` table.
fn vfs_of(fs: &Table) -> mlua::Result<Arc<Vfs>> {
    let key: String = fs.get("vfs")?;
    stellar_vfs::get(&key).ok_or_else(|| mlua::Error::runtime(format!("no file system {key:?}")))
}

fn runtime_error(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// `{ ... }` of a document as the tree table (see `tree.rs`).
pub fn document_table(lua: &Lua, doc: &pdxscript::Document, name: &str) -> mlua::Result<Table> {
    let mut err = None;
    let value: Value = unsafe {
        lua.exec_raw((), |l| {
            if let Err(e) = super::tree::push_document(l, doc, name) {
                err = Some(e);
            }
        })
    }?;
    match (err, value) {
        (Some(e), _) => Err(runtime_error(e)),
        (None, Value::Table(t)) => Ok(t),
        _ => Err(runtime_error("pdxscript: no tree")),
    }
}

impl Source {
    pub(crate) fn new(lua: &Lua) -> mlua::Result<Rc<Source>> {
        let meta = lua.create_table()?;
        let methods = lua.create_table()?;
        methods.set(
            "path",
            lua.create_function(|_, (fs, relative): (Table, mlua::String)| {
                Ok(vfs_of(&fs)?.path(&lossy(&relative)).map(|p| p.to_string_lossy().replace('\\', "/")))
            })?,
        )?;
        methods.set(
            "files",
            lua.create_function(|lua, (fs, subdir, extension): (Table, mlua::String, Option<mlua::String>)| {
                list_files(lua, &*vfs_of(&fs)?, &lossy(&subdir), extension.map(|e| lossy(&e)).as_deref())
            })?,
        )?;
        methods.set(
            "read",
            lua.create_function(|lua, (fs, relative): (Table, mlua::String)| read_file(lua, &*vfs_of(&fs)?, &lossy(&relative)))?,
        )?;
        meta.set("__index", methods)?;
        let stats = lua.create_table()?;
        stats.set("parses", 0)?;
        stats.set("cached", 0)?;
        Ok(Rc::new(Source { meta, by_dir: lua.create_table()?, stats, lines: RefCell::default() }))
    }

    /// The module table.
    pub(crate) fn module(self: &Rc<Self>, lua: &Lua) -> mlua::Result<Table> {
        let m = lua.create_table()?;
        m.set("stats", self.stats.clone())?;
        let s = self.clone();
        m.set(
            "filesystem",
            lua.create_function(move |lua, (game_dir, mods): (Value, Option<Table>)| s.filesystem(lua, game_dir, mods))?,
        )?;
        let s = self.clone();
        m.set("filesystem_of", lua.create_function(move |lua, fs: Value| s.filesystem_of(lua, fs))?)?;
        let s = self.clone();
        m.set(
            "filesystems",
            lua.create_function(move |lua, ()| {
                let out = lua.create_table()?;
                for pair in s.by_dir.pairs::<Value, Value>() {
                    out.push(pair?.1)?;
                }
                Ok(out)
            })?,
        )?;
        m.set(
            "enabled_mods",
            lua.create_function(|lua, documents_dir: mlua::String| enabled_mods_table(lua, &lossy(&documents_dir)))?,
        )?;
        let s = self.clone();
        m.set(
            "game_filesystem",
            lua.create_function(move |lua, (game_dir, documents_dir): (Value, Option<mlua::String>)| {
                s.game_filesystem(lua, game_dir, documents_dir.map(|d| lossy(&d)))
            })?,
        )?;
        let s = self.clone();
        m.set(
            "files",
            lua.create_function(move |lua, (fs, subdir, extension): (Value, mlua::String, Option<mlua::String>)| {
                let fs = s.table_of(lua, fs)?;
                list_files(lua, &*vfs_of(&fs)?, &lossy(&subdir), extension.map(|e| lossy(&e)).as_deref())
            })?,
        )?;
        let s = self.clone();
        m.set(
            "parse",
            lua.create_function(move |lua, (fs, relative): (Value, mlua::String)| {
                let fs = s.table_of(lua, fs)?;
                s.parse(lua, &fs, &lossy(&relative))
            })?,
        )?;
        let s = self.clone();
        m.set("expand", lua.create_function(move |lua, args: MultiValue| s.expand(lua, args))?)?;
        let s = self.clone();
        m.set(
            "definitions",
            lua.create_function(move |lua, (fs, subdir): (Value, mlua::String)| {
                let fs = s.table_of(lua, fs)?;
                s.definitions(lua, &fs, &lossy(&subdir))
            })?,
        )?;
        let s = self.clone();
        m.set("instantiate", lua.create_function(move |lua, args: MultiValue| s.instantiate(lua, args))?)?;
        Ok(m)
    }

    /// `source.filesystem(game_dir [, mods])`.
    fn filesystem(&self, lua: &Lua, game_dir: Value, mods: Option<Table>) -> mlua::Result<Table> {
        let roots = lua.create_table()?;
        let vanilla = lua.create_table()?;
        vanilla.set("path", game_dir.clone())?;
        vanilla.set("name", "vanilla")?;
        roots.push(vanilla)?;
        if let Some(mods) = &mods {
            for m in mods.sequence_values::<Value>() {
                roots.push(m?)?;
            }
        }
        let fs = lua.create_table()?;
        fs.set("game_dir", game_dir.clone())?;
        fs.set("roots", roots)?;
        fs.set_metatable(Some(self.meta.clone()))?;
        let rust: Table = match lua.globals().raw_get::<Value>("RUST")? {
            Value::Table(t) => t,
            _ => return Err(runtime_error("stellar.script.source needs the RUST table (RUST.vfs_open)")),
        };
        let open: Function = rust.get("vfs_open")?;
        let mods = match mods {
            Some(m) => m,
            None => lua.create_table()?,
        };
        let key: Value = open.call((game_dir, mods))?;
        fs.set("vfs", key)?;
        fs.set("rust", rust)?;
        fs.set("parsed", lua.create_table()?)?;
        Ok(fs)
    }

    /// `source.filesystem_of(fs)`: a game directory (a string) as its file system, made once (the
    /// launcher's mods over it when STELLAR_MODS_DIR is set); anything else as it is.
    fn filesystem_of(&self, lua: &Lua, fs: Value) -> mlua::Result<Value> {
        let Value::String(dir) = &fs else { return Ok(fs) };
        if let Value::Table(made) = self.by_dir.raw_get::<Value>(dir.clone())? {
            return Ok(Value::Table(made));
        }
        let made = match std::env::var("STELLAR_MODS_DIR") {
            Ok(docs) if !docs.is_empty() => self.game_filesystem(lua, fs.clone(), Some(docs))?.0,
            _ => self.filesystem(lua, fs.clone(), None)?,
        };
        self.by_dir.raw_set(dir.clone(), made.clone())?;
        Ok(Value::Table(made))
    }

    /// The `fs` table of an `fs` argument (a game directory or a file system).
    fn table_of(&self, lua: &Lua, fs: Value) -> mlua::Result<Table> {
        match self.filesystem_of(lua, fs)? {
            Value::Table(t) => Ok(t),
            other => Err(runtime_error(format!("bad file system ({})", other.type_name()))),
        }
    }

    /// `source.game_filesystem(game_dir [, documents_dir])` -> fs, mods, message.
    fn game_filesystem(
        &self,
        lua: &Lua,
        game_dir: Value,
        documents_dir: Option<String>,
    ) -> mlua::Result<(Table, Table, Value)> {
        let documents = documents_dir.unwrap_or_else(default_documents_dir);
        match enabled_mods_table(lua, &documents)? {
            (Value::Table(mods), _) => {
                let fs = self.filesystem(lua, game_dir, Some(mods.clone()))?;
                Ok((fs, mods, Value::Nil))
            }
            (_, message) => Ok((self.filesystem(lua, game_dir, None)?, lua.create_table()?, message)),
        }
    }

    /// `source.parse(fs, relative)` -> tree | nil, message: the file the game reads for this path,
    /// once per version of the file: the same tree for every reader.
    fn parse(&self, lua: &Lua, fs: &Table, relative: &str) -> mlua::Result<(Value, Value)> {
        let vfs = vfs_of(fs)?;
        let cache: Table = fs.get("parsed")?;
        let version = vfs.version(relative) as f64;
        if let Value::Table(c) = cache.raw_get::<Value>(relative)? {
            if c.raw_get::<Option<f64>>("version")? == Some(version) {
                bump(&self.stats, "cached")?;
                return Ok((c.raw_get("tree")?, c.raw_get("message")?));
            }
        }
        let (tree, message) = match vfs.read(relative) {
            Err(message) => (Value::Nil, Value::String(lua.create_string(&message)?)),
            Ok(text) => match pdxscript::parse(text, relative) {
                Ok(doc) => (Value::Table(document_table(lua, &doc, relative)?), Value::Nil),
                Err(e) => (Value::Nil, Value::String(lua.create_string(&e.message)?)),
            },
        };
        bump(&self.stats, "parses")?;
        let entry = lua.create_table_with_capacity(0, 3)?;
        entry.raw_set("version", version)?;
        entry.raw_set("tree", tree.clone())?;
        entry.raw_set("message", message.clone())?;
        cache.raw_set(relative, entry)?;
        Ok((tree, message))
    }

    /// `source.expand(fs, block [, errors [, depth [, where [, line_base [, used]]]]])`.
    fn expand(&self, lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
        let mut a = args.into_iter();
        let (fs, block, errors, depth, where_, line_base, used) =
            (a.next(), a.next(), a.next(), a.next(), a.next(), a.next(), a.next());
        let fs = self.table_of(lua, fs.unwrap_or(Value::Nil))?;
        self.expand_values(
            lua,
            &fs,
            block.unwrap_or(Value::Nil),
            errors.unwrap_or(Value::Nil),
            depth.unwrap_or(Value::Nil),
            where_.unwrap_or(Value::Nil),
            line_base.unwrap_or(Value::Nil),
            used.unwrap_or(Value::Nil),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn expand_values(
        &self,
        lua: &Lua,
        fs: &Table,
        block: Value,
        errors: Value,
        depth: Value,
        where_: Value,
        line_base: Value,
        used: Value,
    ) -> mlua::Result<Value> {
        if !matches!(block, Value::Table(_)) {
            return Err(runtime_error(format!("source.expand: a block is a table, not a {}", block.type_name())));
        }
        let vfs = vfs_of(fs)?;
        let depth = match depth {
            Value::Nil => 0,
            Value::Integer(n) => n.max(0) as u32,
            Value::Number(n) => n.max(0.0) as u32,
            _ => 0,
        };
        let where_: Vec<u8> = match &where_ {
            Value::String(s) => s.as_bytes().to_vec(),
            Value::Nil => b"?".to_vec(),
            other => lua.coerce_string(other.clone())?.map(|s| s.as_bytes().to_vec()).unwrap_or_else(|| b"?".to_vec()),
        };
        let line_base = match line_base {
            Value::Integer(n) => n as f64,
            Value::Number(n) => n,
            _ => 0.0,
        };
        let mut failure = None;
        let result: Value = unsafe {
            lua.exec_raw((block, errors, used), |l| {
                // the arguments are the first three slots of this call's stack
                let mut cx = Cx {
                    l,
                    vfs: &vfs,
                    errors: if mlua::ffi::lua_type(l, 2) == mlua::ffi::LUA_TTABLE { 2 } else { 0 },
                    used: if mlua::ffi::lua_type(l, 3) == mlua::ffi::LUA_TTABLE { 3 } else { 0 },
                };
                match expand_block(&mut cx, 1, depth, &where_, line_base, 0) {
                    Ok(()) => {
                        mlua::ffi::lua_replace(l, 1);
                        mlua::ffi::lua_settop(l, 1);
                    }
                    Err(e) => {
                        failure = Some(e);
                        mlua::ffi::lua_settop(l, 0);
                    }
                }
            })
        }?;
        match failure {
            Some(e) => Err(runtime_error(e)),
            None => Ok(result),
        }
    }

    /// `source.definitions(fs, subdir)` -> definitions, errors, vars.
    fn definitions(&self, lua: &Lua, fs: &Table, subdir: &str) -> mlua::Result<(Table, Table, Table)> {
        let vfs = vfs_of(fs)?;
        let (defs, errors, vars) = (lua.create_table()?, lua.create_table()?, lua.create_table()?);
        for short in vfs.list(subdir, Some("txt"), game_depth(subdir, Some("txt"))).iter() {
            let path = vfs.path(short).map(|p| p.to_string_lossy().replace('\\', "/"));
            let (tree, message) = self.parse(lua, fs, short)?;
            let mut tree = match tree {
                Value::Table(t) => {
                    let v = lua.create_table()?;
                    for e in t.sequence_values::<Value>() {
                        let Value::Table(e) = e? else { continue };
                        if !e.get::<Value>("op")?.as_boolean().unwrap_or(!e.get::<Value>("op")?.is_nil()) {
                            continue;
                        }
                        let (Value::Table(key), Value::Table(value)) = (e.get::<Value>("key")?, e.get::<Value>("value")?)
                        else {
                            continue;
                        };
                        if let (Value::String(k), Value::String(text)) = (key.get::<Value>("text")?, value.get::<Value>("text")?) {
                            if k.as_bytes().first() == Some(&b'@') {
                                v.set(lua.create_string(&k.as_bytes()[1..])?, text)?;
                            }
                        }
                    }
                    vars.set(short.as_str(), v)?;
                    Some(t)
                }
                _ => {
                    vars.set(short.as_str(), false)?;
                    None
                }
            };
            if tree.is_none() && path.is_some() {
                // parameter blocks interleaved with braces: find the definitions with them blanked
                if let Ok(text) = vfs.read(short) {
                    if let Ok(doc) = pdxscript::parse(Template::new(&text).blank_markers(), short) {
                        tree = Some(document_table(lua, &doc, short)?);
                    }
                }
            }
            let Some(tree) = tree else {
                errors.push(message)?;
                continue;
            };
            let mut previous: Option<Table> = None;
            for e in tree.sequence_values::<Value>() {
                let Value::Table(e) = e? else { continue };
                let line: Value = e.get("line")?;
                let line_number = match &line {
                    Value::Number(n) => Some(*n),
                    Value::Integer(n) => Some(*n as f64),
                    _ => None,
                };
                if let (Some(p), Some(n)) = (&previous, line_number) {
                    p.set("last", n - 1.0)?;
                    previous = None;
                }
                let is_definition = matches!(e.get::<Value>("op")?, Value::String(ref op) if op.as_bytes() == b"=");
                if !is_definition {
                    continue;
                }
                let (Value::Table(key), Value::Table(value)) = (e.get::<Value>("key")?, e.get::<Value>("value")?) else {
                    continue;
                };
                if key.get::<Value>("quoted")?.as_boolean().unwrap_or(!key.get::<Value>("quoted")?.is_nil()) {
                    continue;
                }
                if !value.get::<Value>("text")?.is_nil() {
                    continue;
                }
                let def = lua.create_table_with_capacity(0, 5)?;
                def.set("block", value)?;
                def.set("file", short.as_str())?;
                if let Some(path) = &path {
                    def.set("path", path.as_str())?;
                }
                def.set("line", line)?;
                defs.set(key.get::<Value>("text")?, def.clone())?;
                previous = Some(def);
            }
            if let Some(p) = previous {
                p.set("last", f64::INFINITY)?;
            }
        }
        Ok((defs, errors, vars))
    }

    /// `source.instantiate(fs, def, args [, errors [, where]])` -> block | nil, message.
    fn instantiate(&self, lua: &Lua, args: MultiValue) -> mlua::Result<MultiValue> {
        let mut a = args.into_iter();
        let (fs, def, args, errors, where_) = (a.next(), a.next(), a.next(), a.next(), a.next());
        let fs = self.table_of(lua, fs.unwrap_or(Value::Nil))?;
        let vfs = vfs_of(&fs)?;
        let Some(Value::Table(def)) = def else {
            return Err(runtime_error("source.instantiate: a definition is a table"));
        };
        let failure = |lua: &Lua, message: &[u8]| -> mlua::Result<MultiValue> {
            Ok(MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(message)?)]))
        };
        let file: Option<String> = match def.get::<Value>("file")? {
            Value::String(s) => Some(lossy(&s)),
            _ => None,
        };
        let line = match def.get::<Value>("line")? {
            Value::Integer(n) => n as f64,
            Value::Number(n) => n,
            _ => 1.0,
        };
        let template = match def.get::<Value>("template")? {
            Value::UserData(u) => u,
            _ => {
                // the file's version: a changed file is read again
                let version = file.as_deref().map(|f| vfs.version(f)).unwrap_or(0);
                let path: Option<String> = match def.get::<Value>("path")? {
                    Value::String(s) => Some(lossy(&s)),
                    _ => None,
                };
                let key = path.clone().or_else(|| file.clone()).unwrap_or_default();
                let cached = self.lines.borrow().get(&key).filter(|l| l.version() == version).cloned();
                let lines = match cached {
                    Some(l) => l,
                    None => {
                        let text = match &file {
                            Some(f) => vfs.read(f),
                            None => std::fs::read(path.as_deref().unwrap_or_default()).map_err(|e| e.to_string()),
                        };
                        let text = match text {
                            Ok(t) => t,
                            Err(m) => return failure(lua, m.as_bytes()),
                        };
                        let l = Rc::new(Lines::new(version, text));
                        self.lines.borrow_mut().insert(key, l.clone());
                        l
                    }
                };
                let last = match def.get::<Value>("last")? {
                    Value::Integer(n) => n.clamp(0, u32::MAX as i64) as u32,
                    Value::Number(n) if n >= 0.0 && n < u32::MAX as f64 => n as u32,
                    _ => u32::MAX,
                };
                let u = lua.create_userdata(TemplateBox(Template::new(lines.range(line as u32, last))))?;
                def.set("template", u.clone())?;
                u
            }
        };
        let template = template.borrow::<TemplateBox>()?;
        // the call's arguments, a later one of a name winning (and a nil value taking it away)
        let mut params: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        if let Some(Value::Table(list)) = &args {
            for pair in list.sequence_values::<Value>() {
                let Value::Table(pair) = pair? else { break };
                let name = lua.coerce_string(pair.raw_get::<Value>(1)?)?;
                let Some(name) = name else { continue };
                match lua.coerce_string(pair.raw_get::<Value>(2)?)? {
                    Some(v) => params.insert(name.as_bytes().to_vec(), v.as_bytes().to_vec()),
                    None => params.remove(&*name.as_bytes()),
                };
            }
        }
        let text = template.0.generate(&params.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect());
        let mut full = vec![b'\n'; (line as usize).saturating_sub(1)];
        full.extend_from_slice(&text);
        let doc = match pdxscript::parse(full, file.as_deref().unwrap_or("")) {
            Ok(d) => d,
            Err(e) => return failure(lua, &e.message),
        };
        let tree = document_table(lua, &doc, file.as_deref().unwrap_or(""))?;
        // tree[1] must be a statement with a block
        let value = match tree.raw_get::<Value>(1)? {
            Value::Table(e) => match (e.get::<Value>("op")?, e.get::<Value>("value")?) {
                (op, Value::Table(v)) if !op.is_nil() && op.as_boolean() != Some(false) && v.get::<Value>("text")?.is_nil() => Some(v),
                _ => None,
            },
            _ => None,
        };
        let Some(value) = value else {
            let message = format!("{}:{}: not a definition after substitution", file.unwrap_or_default(), line as i64);
            return failure(lua, message.as_bytes());
        };
        drop(template);
        let result = self.expand_values(
            lua,
            &fs,
            Value::Table(value),
            errors.unwrap_or(Value::Nil),
            Value::Nil,
            where_.unwrap_or(Value::Nil),
            Value::Number(line - 1.0),
            Value::Nil,
        )?;
        Ok(MultiValue::from_iter([result]))
    }
}

fn bump(stats: &Table, key: &str) -> mlua::Result<()> {
    let n: f64 = stats.raw_get(key)?;
    stats.raw_set(key, n + 1.0)
}

fn list_files(lua: &Lua, vfs: &Vfs, subdir: &str, extension: Option<&str>) -> mlua::Result<Table> {
    let l = vfs.list(subdir, extension, game_depth(subdir, extension));
    lua.create_sequence_from(l.iter().map(|s| s.as_str()))
}

fn read_file(lua: &Lua, vfs: &Vfs, relative: &str) -> mlua::Result<(Value, Value)> {
    Ok(match vfs.read(relative) {
        Ok(bytes) => (Value::String(lua.create_string(&bytes)?), Value::Nil),
        Err(e) => (Value::Nil, Value::String(lua.create_string(&e)?)),
    })
}

/// `source.enabled_mods(documents_dir)` -> mods | nil, message, as tables.
fn enabled_mods_table(lua: &Lua, documents_dir: &str) -> mlua::Result<(Value, Value)> {
    match enabled_mods(documents_dir) {
        Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e.as_bytes())?))),
        Ok(mods) => {
            let list = lua.create_table()?;
            for m in mods {
                let t = lua.create_table()?;
                t.set("descriptor", m.descriptor)?;
                let replace = lua.create_table()?;
                for r in &m.replace {
                    replace.set(r.as_str(), true)?;
                }
                t.set("replace", replace)?;
                if let Some(a) = m.archive {
                    t.set("archive", a)?;
                }
                if let Some(n) = m.name {
                    t.set("name", n)?;
                }
                t.set("path", m.path)?;
                list.push(t)?;
            }
            Ok((Value::Table(list), Value::Nil))
        }
    }
}

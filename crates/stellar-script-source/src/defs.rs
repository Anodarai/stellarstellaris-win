//! `source.definitions` and `source.instantiate`: the top-level `name = { ... }` of every file of a
//! folder in load order, and a scripted trigger, effect or value as the game reads it for a call.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use pdxscript::{Block, Document, Entry, Op, Statement, Value};

use crate::expand::{expand, Context, ExpandedBlock};
use crate::{Error, FileSystem, Result, Template};

/// A top-level `name = { ... }`.
pub struct Definition {
    pub name: Vec<u8>,
    /// relative to the file system (`common/scripted_triggers/x.txt`)
    pub file: String,
    /// the file the game reads for it
    pub path: Option<String>,
    pub line: u32,
    /// the line before the next top-level entry of its file; `u32::MAX`: to the end of the file
    pub last: u32,
    doc: Arc<Document>,
    /// the entry of the document's root
    entry: usize,
    template: OnceLock<Template>,
}

impl Definition {
    pub fn block(&self) -> Block<'_> {
        match self.doc.root().get(self.entry) {
            Some(Entry::Statement(Statement { value: Value::Block(b), .. })) => b,
            _ => unreachable!("a definition is a statement with a block"),
        }
    }

    /// The parsed file the definition is in.
    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// The definition's text (lines `line` to `last` of its file) as a template, made once: a file
    /// changed afterwards needs its definitions read again.
    pub fn template(&self, fs: &FileSystem) -> Result<&Template> {
        if let Some(t) = self.template.get() {
            return Ok(t);
        }
        let lines = fs.lines(&self.file)?;
        let t = Template::new(lines.range(self.line, self.last));
        Ok(self.template.get_or_init(|| t))
    }
}

/// One file's top-level `@name = value` statements (name without `@` -> text); `None` for a file
/// that [`FileSystem::parse`] does not read.
pub type FileVars = Option<HashMap<Vec<u8>, Vec<u8>>>;

/// What [`definitions`] gives.
#[derive(Default)]
pub struct Definitions {
    /// in the order the names were first defined; a later definition takes the earlier one's place
    list: Vec<Definition>,
    index: HashMap<Vec<u8>, usize>,
    pub errors: Vec<Error>,
    /// per file, in load order, from the parse made here (a reader of a file's variables need not
    /// parse it again)
    pub vars: Vec<(String, FileVars)>,
}

impl Definitions {
    pub fn get(&self, name: impl AsRef<[u8]>) -> Option<&Definition> {
        self.index.get(name.as_ref()).map(|&i| &self.list[i])
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Definition> {
        self.list.iter()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn add(&mut self, d: Definition) -> usize {
        match self.index.get(&d.name) {
            Some(&i) => {
                self.list[i] = d;
                i
            }
            None => {
                self.index.insert(d.name.clone(), self.list.len());
                self.list.push(d);
                self.list.len() - 1
            }
        }
    }
}

impl<'a> IntoIterator for &'a Definitions {
    type Item = &'a Definition;
    type IntoIter = std::slice::Iter<'a, Definition>;
    fn into_iter(self) -> Self::IntoIter {
        self.list.iter()
    }
}

/// `source.definitions(fs, subdir)`: the top-level `name = { ... }` statements of the folder's
/// `.txt` files, files in name order, a later definition replacing an earlier one.
pub fn definitions(fs: &FileSystem, subdir: &str) -> Definitions {
    let mut out = Definitions::default();
    for short in fs.files(subdir, Some("txt")).iter() {
        let path = fs.path(short);
        let parsed = fs.parse(short);
        let vars = parsed.as_ref().ok().map(|tree| {
            tree.root()
                .statements()
                .filter_map(|s| Some((s.key.text.strip_prefix(b"@")?.to_vec(), s.value.text()?.to_vec())))
                .collect()
        });
        out.vars.push((short.clone(), vars));
        let doc = match parsed {
            Ok(tree) => tree,
            Err(message) => {
                // parameter blocks interleaved with braces: find the definitions with them blanked
                let blanked = path.as_ref().and_then(|_| fs.read(short).ok()).and_then(|text| {
                    pdxscript::parse(Template::new(&text).blank_markers(), short).ok()
                });
                match blanked {
                    Some(tree) => Arc::new(tree),
                    None => {
                        out.errors.push(message);
                        continue;
                    }
                }
            }
        };
        // the definition of the entry before, which ends before the next one
        let mut previous: Option<usize> = None;
        for (i, e) in doc.root().iter().enumerate() {
            if let Some(p) = previous.take() {
                out.list[p].last = e.line().saturating_sub(1);
            }
            let Entry::Statement(s) = e else { continue };
            if s.op == Op::Eq && !s.key.quoted && matches!(s.value, Value::Block(_)) {
                previous = Some(out.add(Definition {
                    name: s.key.text.to_vec(),
                    file: short.clone(),
                    path: path.clone(),
                    line: s.line,
                    last: u32::MAX,
                    doc: doc.clone(),
                    entry: i,
                    template: OnceLock::new(),
                }));
            }
        }
    }
    out
}

/// `source.instantiate(fs, def, args, errors, location)`: a scripted trigger, effect or value
/// definition as the game reads it for a call with these arguments (`(name, value)`, a later one of
/// a name winning): its template rewritten for the call, parsed at its lines in its file, its
/// inline scripts expanded. `cx.location` is the location the game gives the instance ("file:
/// scripted effect x at <the call's location>"), for the inline script content in it;
/// `cx.line_base` is set by this.
pub fn instantiate<K: AsRef<[u8]>, V: AsRef<[u8]>>(
    fs: &FileSystem,
    def: &Definition,
    args: &[(K, V)],
    cx: &mut Context<'_>,
) -> Result<ExpandedBlock> {
    let template = def.template(fs)?;
    let text = crate::generate(template, args);
    let before = (def.line - 1) as usize;
    let mut full = Vec::with_capacity(before + text.len());
    full.resize(before, b'\n');
    full.extend_from_slice(&text);
    let tree = pdxscript::parse(full, &def.file).map_err(|e| Error(e.message))?;
    let tree = Arc::new(tree);
    let Some(Entry::Statement(Statement { value: Value::Block(block), .. })) = tree.root().get(0) else {
        return Err(Error::new(format!("{}:{}: not a definition after substitution", def.file, def.line)));
    };
    cx.line_base = def.line - 1;
    Ok(match expand(fs, block, cx) {
        Some(expanded) => expanded,
        None => ExpandedBlock::plain(tree.clone(), Some(0)),
    })
}

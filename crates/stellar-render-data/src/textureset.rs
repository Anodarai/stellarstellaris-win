//! The textures a game can show, by what shows them (`render.texture_set`, `docs/profiling.md`
//! section 13): the parts that read game files. The world's part (ships, planets: the simulation's
//! objects and `render.system`) is read through the Lua that remains, in `lua.rs`.

use std::collections::{BTreeSet, HashMap};

use pdxscript::{Block, Entry, Value};

use crate::portraits::{BlockRef, Portraits};

/// `tostring(v):gsub('"', "")`: every quote removed.
pub fn unquote_all(s: &str) -> String {
    s.replace('"', "")
}

/// Every string value of a parsed block (any depth, at most 12 deep) ending in an image's extension
/// (`images`), and every value or key naming one of `names` (`refs`).
pub fn scan_block(b: Block<'_>, images: &mut BTreeSet<String>, refs: &mut BTreeSet<String>, names: Option<&HashMap<String, BlockRef>>, depth: u32) {
    if depth > 12 {
        return;
    }
    let text = |t: &str, images: &mut BTreeSet<String>, refs: &mut BTreeSet<String>| {
        let s = unquote_all(t);
        let low = s.to_ascii_lowercase();
        if low.ends_with(".dds") || low.ends_with(".tga") {
            images.insert(s);
        } else if names.is_some_and(|n| n.contains_key(&s)) {
            refs.insert(s);
        }
    };
    for e in b.iter() {
        match e {
            Entry::Token(t) => text(&t.to_str_lossy(), images, refs),
            Entry::Block(inner) => scan_block(inner, images, refs, names, depth + 1),
            Entry::Condition(c) => scan_block(c.body, images, refs, names, depth + 1),
            Entry::Statement(s) => {
                match s.value {
                    Value::Token(t) => text(&t.to_str_lossy(), images, refs),
                    Value::Block(inner) => scan_block(inner, images, refs, names, depth + 1),
                }
                if let Some(n) = names {
                    let k = s.key.to_str_lossy();
                    if n.contains_key(k.as_ref()) {
                        refs.insert(k.to_string());
                    }
                }
            }
        }
    }
}

/// The lines `portrait ENTITY` and `portrait_texture PATH` of the portraits of species whose
/// portrait keys are `keys` (a portrait group's portraits, or a portrait), in sorted order.
pub fn portrait_lines(db: &Portraits, keys: &BTreeSet<String>) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for key in keys {
        let mut images = BTreeSet::new();
        let mut refs = BTreeSet::new();
        if let Some(group) = db.groups.get(key) {
            scan_block(group.block(), &mut images, &mut refs, Some(&db.portraits), 0);
        } else if db.portraits.contains_key(key) {
            refs.insert(key.clone());
        }
        for name in &refs {
            let Some(p) = db.portraits.get(name) else { continue };
            let mut inner = BTreeSet::new();
            scan_block(p.block(), &mut images, &mut inner, None, 0);
            for s in p.block().statements() {
                if s.key.text == b"entity" {
                    if let Value::Token(t) = s.value {
                        out.push(("portrait", unquote_all(&t.to_str_lossy())));
                    }
                }
            }
        }
        for path in images {
            out.push(("portrait_texture", path));
        }
    }
    out
}

/// `gui()`: the sprites' textures, one `gui<TAB>PATH` line each, sorted and distinct.
pub fn gui_text<'a>(textures: impl IntoIterator<Item = &'a str>) -> String {
    let set: BTreeSet<&str> = textures.into_iter().filter(|t| !t.is_empty()).collect();
    set.into_iter().map(|t| format!("gui\t{t}")).collect::<Vec<_>>().join("\n")
}

/// The `entity = X` of a planet class (the last one with a token value), unquoted.
pub fn last_entity(b: Block<'_>) -> Option<String> {
    let mut base = None;
    for s in b.statements() {
        if s.key.text == b"entity" {
            if let Value::Token(t) = s.value {
                base = Some(unquote_all(&t.to_str_lossy()));
            }
        }
    }
    base
}

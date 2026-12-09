//! `RUST.vfs_*`, the file system as the Lua sees it. Goes with the Lua.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use mlua::{Lua, Table, Value};

use crate::{game_depth, get, open, Mount, Vfs};

fn by_key(key: &str) -> mlua::Result<Arc<Vfs>> {
    get(key).ok_or_else(|| mlua::Error::runtime(format!("no file system {key:?}")))
}

/// `RUST.vfs_*` in a Lua state's `RUST` table.
///
/// - `vfs_open(game_dir, mods)`: mods is a list of `{ path = dir, replace = { [folder] = true } }`
///   (`stellar.script.source.enabled_mods`); returns the file system's key
/// - `vfs_list(key, sub, ext [, depth])` -> sorted relative paths (depth: the game's for the
///   folder when nil); `vfs_dirs(key, sub)` -> folders; `vfs_depth(sub, ext)` -> the game's depth
/// - `vfs_path(key, rel)` -> the file's path or nil; `vfs_read(key, rel)` -> its text, or nil and a
///   message
/// - `vfs_version(key, rel)` -> a number; `vfs_invalidate(key [, rel])`
/// - `vfs_scan(key)` -> the files found changed; `vfs_changes(key, since)` -> the changes after
///   sequence number since, and the last one; `vfs_changed(key, rels)`: these changed (invalidated and logged); `vfs_watch(key)`: watch the
///   mounts ([`Vfs::watch`])
pub fn register(lua: &Lua, rust: &Table) -> mlua::Result<()> {
    rust.set(
        "vfs_open",
        lua.create_function(|_, (game_dir, mods): (String, Option<Table>)| {
            let mut mounts = vec![Mount { path: PathBuf::from(game_dir), replace: HashSet::new() }];
            if let Some(mods) = mods {
                for m in mods.sequence_values::<Table>() {
                    let m = m?;
                    let path: String = m.get("path")?;
                    let mut replace = HashSet::new();
                    if let Ok(Value::Table(r)) = m.get::<Value>("replace") {
                        for pair in r.pairs::<Value, Value>() {
                            let (k, v) = pair?;
                            match (k, v) {
                                (Value::String(s), Value::Boolean(true)) => {
                                    replace.insert(s.to_str()?.trim_end_matches('/').replace('\\', "/"));
                                }
                                (Value::Integer(_), Value::String(s)) => {
                                    replace.insert(s.to_str()?.trim_end_matches('/').replace('\\', "/"));
                                }
                                _ => {}
                            }
                        }
                    }
                    mounts.push(Mount { path: PathBuf::from(path), replace });
                }
            }
            Ok(open(mounts).0)
        })?,
    )?;
    rust.set(
        "vfs_list",
        lua.create_function(|lua, (key, sub, ext, depth): (String, String, Option<String>, Option<i32>)| {
            let v = by_key(&key)?;
            let depth = depth.unwrap_or_else(|| game_depth(&sub, ext.as_deref()));
            let l = v.list(&sub, ext.as_deref(), depth);
            lua.create_sequence_from(l.iter().map(|s| s.as_str()))
        })?,
    )?;
    rust.set(
        "vfs_depth",
        lua.create_function(|_, (sub, ext): (String, Option<String>)| Ok(game_depth(&sub, ext.as_deref())))?,
    )?;
    rust.set(
        "vfs_dirs",
        lua.create_function(|lua, (key, sub): (String, String)| {
            let v = by_key(&key)?;
            lua.create_sequence_from(v.dirs(&sub))
        })?,
    )?;
    rust.set(
        "vfs_path",
        lua.create_function(|_, (key, rel): (String, String)| {
            Ok(by_key(&key)?.path(&rel).map(|p| p.to_string_lossy().replace('\\', "/")))
        })?,
    )?;
    rust.set(
        "vfs_read",
        lua.create_function(|lua, (key, rel): (String, String)| match by_key(&key)?.read(&rel) {
            Ok(bytes) => Ok((Some(lua.create_string(&bytes)?), None)),
            Err(e) => Ok((None, Some(e))),
        })?,
    )?;
    rust.set(
        "vfs_version",
        lua.create_function(|_, (key, rel): (String, String)| Ok(by_key(&key)?.version(&rel) as f64))?,
    )?;
    rust.set(
        "vfs_scan",
        lua.create_function(|lua, key: String| lua.create_sequence_from(by_key(&key)?.scan()))?,
    )?;
    rust.set(
        "vfs_changes",
        lua.create_function(|lua, (key, since): (String, Option<usize>)| {
            let (list, last) = by_key(&key)?.changes_since(since.unwrap_or(0));
            Ok((lua.create_sequence_from(list)?, last))
        })?,
    )?;
    rust.set(
        "vfs_watch",
        lua.create_function(|_, key: String| Ok(by_key(&key)?.watch().map_err(mlua::Error::runtime)?))?,
    )?;
    rust.set(
        "vfs_changed",
        lua.create_function(|_, (key, rels): (String, Vec<String>)| {
            by_key(&key)?.changed(&rels);
            Ok(())
        })?,
    )?;
    rust.set(
        "vfs_invalidate",
        lua.create_function(|_, (key, rel): (String, Option<String>)| {
            by_key(&key)?.invalidate(rel.as_deref());
            Ok(())
        })?,
    )?;
    Ok(())
}

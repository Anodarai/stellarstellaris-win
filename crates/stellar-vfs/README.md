# stellar-vfs

The game's files as the game sees them: the game directory with the enabled mods over it, one file
system per set of mounts, shared by the process. It is `sim/src/vfs.rs` and `sim/src/vfs_folders.rs`
moved unchanged, so that crates below the simulation (`stellar-script-source`) can use it;
`sim/src/vfs.rs` re-exports it. The `lua` feature adds `register` (`RUST.vfs_*`, `src/lua.rs`),
which the simulation uses and which goes with the Lua. See `docs/script_loading.md`.

```
cargo_msvc.cmd test
```

`tests::mounts_override_replace_and_sort` fails on Windows, as it did in the simulation: it writes
`A.txt` and `a.txt`, one file there.

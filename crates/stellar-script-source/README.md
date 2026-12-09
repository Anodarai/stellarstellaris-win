# stellar-script-source

Status: ported from `lua/stellar/script/source.lua`; the mlua oracle shows 0 differences against it
(game files, launcher mods, 113 workshop mods, fuzz). Not wired into any caller yet (see "Wiring").

The game's script files as the game reads them: mods over the game folder, `inline_script` expanded,
scripted triggers, effects and values instantiated with arguments. Built on `pdxscript` (parser,
reader) and `stellar-vfs` (the mounts' file system, moved out of `sim/src/vfs.rs`).

## API

| Rust | `source.lua` |
|---|---|
| `FileSystem::new(game_dir, &[Mod])` | `source.filesystem(game_dir, mods)` |
| `FileSystem::of(game_dir)` | `source.filesystem_of(game_dir)` (made once per folder; `STELLAR_MODS_DIR` mounts the launcher's mods) |
| `FileSystem::game(game_dir, documents_dir) -> (fs, mods, error)` | `source.game_filesystem` |
| `fs.path(rel)`, `fs.files(dir, ext)`, `fs.read(rel)` | `fs:path`, `fs:files`, `fs:read` |
| `fs.parse(rel) -> Arc<Document>` | `source.parse(fs, rel)` (cached) |
| `fs.vfs()`, `fs.game_dir()` | the mounts' VFS; the folder given |
| `filesystems()`, `stats()` | the made file systems; parse counters |
| `enabled_mods(documents_dir)`, `default_documents_dir()` | `source.enabled_mods`, the documents folder |
| `definitions(fs, dir) -> Definitions` (`Definition`, `FileVars`) | `source.definitions` |
| `instantiate(fs, def, args, cx)` | `source.instantiate` |
| `expand(fs, block, cx)`, `expand_entry(fs, entry, cx)` with `Context` -> `Option<ExpandedBlock>` (`block()`, `inline(block, i)`, `document()`, `inlined()`) | `source.expand` |
| `Template::new`, `generate(template, args)` | the `$PARAM$` / `[[PARAM] ... ]` templates |
| `Mod`, `Error` | mod descriptors; messages as the Lua's strings |

## Oracle

`tests/oracle.rs` runs `source.lua` in LuaJIT (the simulation's patched one, with the VFS bound as the
sim binds it) and this crate on the same work, comparing every listing, path, parse, expansion (with
the "inline" origin tags) and instantiation.

| Run | Folders | Files | Parses | Definition blocks expanded | Files expanded | Instances | Differences |
|---|---|---|---|---|---|---|---|
| vanilla 4.6.1 | 1,205 | 44,292 (5,012 script) | 5,013 | 21,802 | 2,355 | 14,512 | 0 |
| launcher mods (15) | 1,269 | 44,935 | 5,118 | 21,845 | 2,379 | 14,527 | 0 |
| workshop mods (all 113) | 1,635 | 55,883 | 8,499 | 39,840 | 5,023 | 27,356 | 0 |
| `fuzz_templates` | 100,000 random templates and argument sets | | | | | | 0 |
| `fuzz_files` | 1,000 rounds | | 3,000 | 2,236 | 2,004 | 4,472 | 0 |
| `mods_and_overrides` | synthetic mods: mod lists, overrides, `replace_path`, plain-mode listings and paths | | | | | | 0 |

In the workshop run 16,042 argument sets came from the scripts themselves; one instantiation errors
out, identically on both sides. Breaking the origin tags and the `\$` unescape on purpose gave 2,033
and 27,729 differences, so the oracle can fail.

```
set STELLARIS_DIR=H:\SteamLibrary\steamapps\common\Stellaris
crates\stellar-script-source\cargo_msvc.cmd test --release --test oracle -- --nocapture --test-threads=1
```

Optional: `SCRIPT_SOURCE_DOCS` (the documents folder), `SCRIPT_SOURCE_WORKSHOP=0` (skip the workshop
run), `SCRIPT_SOURCE_FUZZ` (rounds). `NoDefaultCurrentDirectoryInExePath` must be unset (the vendored
LuaJIT build); `cargo_msvc.cmd` does that. The three game runs take about 164 s together (run them
in the background). `--lib` has 5 unit tests.

## Timings

`cargo_msvc.cmd run --release --example bench -- <game folder> [documents folder]`: each side
cold (VFS caches and parse caches emptied, files in the OS cache after a warm-up pass) lists every
folder, parses every script file, builds `definitions` of every `common/` folder, expands every file
of `common/` and `events/`, instantiates every scripted trigger, effect and value twice (no
arguments, every parameter given). The counts of both sides are identical in every run. Seconds:

| | list | parse | definitions | expand | instantiate | total |
|---|---|---|---|---|---|---|
| vanilla, Lua | 0.114 | 2.147 | 0.082 | 2.918 | 0.342 | 5.603 |
| vanilla, Rust | 0.110 | 0.452 | 0.011 | 0.602 | 0.058 | 1.233 (4.5x) |
| 15 launcher mods, Lua | 0.713 | 3.548 | 0.020 | 1.320 | 0.467 | 6.067 |
| 15 launcher mods, Rust | 0.670 | 1.562 | 0.010 | 0.560 | 0.059 | 2.862 (2.1x) |

Listing is the filesystem's cost on both sides. With mods, parsing dominates and is I/O bound
(about 3x slower than vanilla in Rust too: more, scattered files).

## Differences from the Lua

- It follows the VFS mode the sim and renderer use (`stellar-vfs`). The Lua's plain mode (LuaJIT
  `FindFirstFileA` listing: no game depth, case-insensitive dedup, dotfiles included) lists
  differently and is not ported; the synthetic test compares listings and paths against it only
  where they agree.
- `Definitions` iterate in first-definition order, not `pairs` order.
- `expand` returns `None` for "unchanged" and a new `Document` otherwise (the Lua returns the same
  tree). An expanded block carries no `last` (as in the Lua); a root expansion has an empty document
  name; warnings are not copied. A statement's block is wrapped under a dummy statement `_`.
- The "inline" origin tags live in a side table keyed by (block id, entry index) (`ExpandedBlock::inline`).
  Re-expanding an already expanded block does not keep the earlier tags.
- Non-UTF-8 relative paths are lossy.
- `enabled_mods` on a missing file says "No such file or directory" as the Lua's C does; other OS
  errors use Rust's wording.
- The parse cache is process-wide per mount set; the `lines` cache is per `FileSystem`.
- Block nesting inside `expand` is iterative; inline recursion is limited to depth 32.
- A script that includes itself twice expands to 2^32 entries in both implementations; the fuzz
  scripts are acyclic for that reason (the single self-include is in `mods_and_overrides`).

## Other changes in this branch

- **`crates/stellar-vfs`**: `sim/src/vfs.rs` and `vfs_folders.rs` moved here unchanged (`sim/src/vfs.rs`
  is now `pub use stellar_vfs::*;`). The `RUST.vfs_*` Lua bindings (`register`) are behind feature
  `lua`. Its test `tests::mounts_override_replace_and_sort` fails on Windows (it writes both `A.txt`
  and `a.txt`); it failed before the move.
- **`crates/pdxscript`**: the reader takes `inline_script: Option<&InlineScript>`, a
  `dyn for<'r> Fn(&Statement, &mut Reader<'r>)` called for every `inline_script` statement as the Lua's
  reader hook is (it must call `Reader::block()` to consume `{ ... }`; `Fn`, not `FnMut`, because that
  block may hold another `inline_script`). `Builder::next_position` gives the (block id, entry index)
  of the next entry. Its oracle (the callback added to the dump format): 0 differences on 20,000
  fuzz texts x 3 modes and 4,794 game script files.
- The sim's two timing tests `preempt::tests::preempts_*_code` fail identically on the base commit.

## Wiring (callers of `stellar.script.source`, not changed here)

- `lua`: `init.lua`
- `lua/stellar/graph`: `modifier_types.lua`, `modifiers.lua`; `lua/stellar/script`: `shadow.lua`
- `sim/lua/engine`: `defs`, `economy`, `exploration`, `localisation`, `modifiers`, `reload`, `research`
- `sim/lua/engine/ai`: `designer`, `navy`, `shipbuilding`; `ai/economy`: `plans`;
  `engine/economy`: `units`; `engine/fleets`: `actions`, `create`, `movement`;
  `engine/newgame`: `empires`, `init`, `planetgen`, `scenario`, `systems`;
  `engine/script`: `creation`, `objects_fleets`; `engine/store`: `bridge`
- `sim/lua/simscript`: `db`, `modcheck`; `simscript/handlers`: `diplomacy_federations`,
  `fleet_create`, `planet_effects`
- `sim/render/lua/render` (17 files) and `render/windows` (26 files):
  `grep -rl stellar.script.source sim/render/lua`
- `tools`: `graph_mapping`, `make_modifier_types`, `modifier_types_test`; `tools/dev/everything.lua`
- `sim/src/runtime.rs` only mentions it in a comment.

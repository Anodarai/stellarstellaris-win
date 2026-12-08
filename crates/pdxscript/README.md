# pdxscript

Paradox script (the Clausewitz/Jomini text format) as Stellaris reads and writes it: the Rust port
of `lib/stellar-lua-pdxscript`, with its semantics. `write` is byte-identical to the Lua's. Text is
bytes throughout; nothing assumes UTF-8. The only dependency is `memchr`.

## API

| Rust | Lua | |
|---|---|---|
| `parse`, `write`, `write_into`, `unescape`, `Document`, `Builder` | `pdxscript.lua` | the tree everything reads |
| `lexer`: `Profile::of`, `Lexer`, `tokenize`, `id` | `pdxlexer.lua` | the game's tokenizer, per version |
| `reader`: `Profile::of`, `read`, `Options`, `Reading` | `pdxreader.lua` | the game's statement reader |
| `math`: `Profile::of`, `evaluate`, `solve`, `substitute`, `text`, `literal` | `pdxmath.lua` | the game's inline math |
| `ast`: `parse`, `Options`, `Ast::{print, walk, tree}`, `parse_math` | `pdxast.lua` | lossless typed tree with diagnostics |
| `versions`: `keyword`, `measured`, `requirements`, `Requirements::add` | `pdxversions.lua` | which versions know a script's keywords |

```rust
let doc = pdxscript::parse(std::fs::read(path)?, "common/x.txt")?; // a Vec is taken, not copied
for entry in doc.root() {
    if let pdxscript::Entry::Statement(s) = entry {
        println!("{} {}", s.key.to_str_lossy(), s.op.as_str());
    }
}
let text: Vec<u8> = doc.write();
```

The Lua tree's tables become:

| Lua | Rust |
|---|---|
| `{ key, op, value, line }` | `Entry::Statement(Statement)`; `value` is `Value::Token` or `Value::Block` |
| `{ text, quoted, line }` | `Token`; `Entry::Token` in a list |
| a block (array of entries, `line`, `last`) | `Block`: `iter`, `len`, `get`, `line`, `last` |
| a block's `type` (`rgb`, `hsv`, ...) | `Block::tag` |
| `{ param, negated, ... }` | `Entry::Condition(Condition)`, entries in `body` |
| `tree.warnings`, `tree.name` | `Document::warnings`, `Document::name` |
| `nil, message` | `Err(ParseError)`; `to_string()` is the Lua's message |

Also: `Block::{statements, tokens, fields, field, last_field, field_text, field_block}`.

## For integrators

- **`Cargo.toml` has its own `[workspace]` and profiles**, so the crate builds alone. Remove both
  when it joins a workspace (and keep `opt-level = 2` for its tests, or the oracle crawls).
- A `Document` owns its text; it is `'static`, `Send + Sync`, and can be cached or parsed in
  parallel. Entries and blocks borrow from it.
- **It is not edited in place.** What the Lua did by changing tables (a save's head,
  `inline_script` expansion, a new game's tree) is done with `Builder`, copying what is kept
  (`copy`, `copy_entries`; `open_statement` ... `close`).
- For a world-store build: a block's entries are contiguous, `Block::id` is below
  `Document::counts().1` (an index for side tables), `counts` gives the sizes to allocate, and
  `op as u8` is the store's operator code (`engine/store/core.lua` `OPS`). Strings are not interned.
- Lines are 1-based. Built entries have line 0 unless copied, given a `Text` with a line, or placed
  after `Builder::set_line`.
- Not part of this crate: `lua/stellar/script` (file system and load order, `inline_script`
  expansion, templates, definitions), the game-layout save writer in `engine/savegame.lua`, and
  LuaJIT's number formatting. `source.expand` tags spliced entries with where they came from
  (`inline`); this tree has no per-entry tag, so its port keeps that beside the tree.

## Tests

```
cargo test --test unit                                  # the Lua library's own tests, ported
cargo test --release --test oracle -- --nocapture       # this crate against the Lua, in LuaJIT
cargo run --release --example bench -- <game folder> [save.sav]
```

The oracle reads `STELLARIS_DIR` (every `.txt`, `.gui`, `.gfx`, `.asset`), `PDXSCRIPT_SAVES`,
`PDXSCRIPT_SAVE_LIMIT`, `PDXSCRIPT_FUZZ` and `PDXSCRIPT_LUA`; see the head of `tests/oracle.rs`.
Building the vendored LuaJIT fails ("'minilua' is not recognized") if the environment variable
`NoDefaultCurrentDirectoryInExePath` is set; unset it, an empty value is not enough.

When the Lua library goes, delete `tests/oracle.rs`, `tests/oracle/`, `examples/bench.rs` and the
dev-dependencies `mlua` and `zip`. `data/keywords.tsv` is already a copy here.

## Oracle results (2026-12-08, Stellaris 4.6.1)

No differences anywhere.

| Input | Compared |
|---|---|
| Fuzz | 100,000 texts parsed and written (59,359 errors, 28,109 with warnings); 20,000 each through the lexer and reader (in 2 modes) and the ast; 100,000 math expressions (537 crash the game) |
| Versions | 52 versions' profiles, 10,462 keywords |
| Game, script folders | 4,794 files, 58.3 MB; 4 parse errors (same message), 70 warnings |
| Game, other text files | 214 files, 2.3 MB; 5 parse errors, 18 warnings |
| Saves | 18 saves, 36 texts, 2,106 MB; 0 parse errors, 239,781 warnings |

Tree, errors, warnings and written text on all of these; lexer, reader and ast on every game file
(251 also as 1.2.5 and 2.8.1) and on save texts under 40 MB. Breaking the writer, lexer, reader,
math and ast on purpose, one at a time, was caught each time.

The four script-folder errors are files that are not script (`HOW_TO_MAKE_NEW_SHIPS.txt`, two
credits files, a font licence).

## Timings

Ryzen 7 9800X3D, one thread, best of 3. Memory: Lua's as the collector counts it; Rust's computed
from the sizes of its buffers (text, entries, blocks).

| 4,794 script files, 58.3 MB, 2.25 M entries | Lua | Rust | |
|---|---|---|---|
| parse | 1.339 s | 0.086 s | 15.6x |
| write | 0.626 s | 0.027 s | 23.6x |
| walk every entry | 0.208 s | 0.010 s | 20.5x |
| memory | 870 MB | 136 MB | 6.4x |

| a 218 MB gamestate, 11.1 M entries | Lua | Rust | |
|---|---|---|---|
| parse | 5.799 s | 0.227 s | 25.5x |
| write | 2.468 s | 0.120 s | 20.6x |
| walk every entry | 0.852 s | 0.037 s | 23.1x |
| memory | 3,882 MB | 590 MB | 6.6x |

## Where it differs from the Lua

None of these showed up on game files or saves.

- `parse` refuses texts of 4 GiB or more.
- `ast`: diagnostics at the same line and column keep the order they were found in (the Lua's sort
  is unstable); the oracle sorts both. Blocks nested past 2000 are read flat; math nested past 500
  or chained past 4000 gives "nested too deeply" / "too long". Where a diagnostic's message quotes
  a token, non-UTF-8 bytes become U+FFFD (the ast oracle fuzzes with UTF-8 only).
- `ast`: tokens are ranges of the source, so editing one and printing (which the Lua allows) is not
  possible. `walk` does not visit the file itself. `from`/`to` are 0-based and half open.
- `Ast::tree`: a statement with no value (after an error) gets an empty unquoted one, not nil.
- `reader`: the `inline_script` callback is not ported (the calls are only counted); `globals` are
  tokens, not strings.
- Deeply nested input does not overflow the stack (tested to 20,000 levels).

Ported from stellar-lua-pdxscript at `6fa477d` (MIT, `LICENSE.txt`).

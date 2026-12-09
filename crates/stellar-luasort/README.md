# stellar-luasort

`table.sort` exactly as LuaJIT 2.1 does it (`lib_table.c`, `auxsort`: Lua 5.1's quicksort with the
median of three; the simulation installs the same algorithm as `sim/src/table_sort.lua`). The same
comparisons in the same order give the same order of elements, ties and comparators that are not a
strict order included. Every port that sorts where the Lua sorted uses this, so equal elements end
up where the Lua put them; `std`'s sorts would not.

```rust
stellar_luasort::sort_by(&mut v, |a, b| a.key < b.key)?; // Err(InvalidOrder) where Lua raises
stellar_luasort::sort_f64(&mut xs)?;                      // table.sort(xs)
```

Used by `crates/stellar-graph` (the pull order by level) and `crates/stellar-newgame` (Triangle's
point sort, the Lloyd relaxation's cells), whose oracles check the result against LuaJIT bit for bit.

Tests: `cargo test` in this folder.

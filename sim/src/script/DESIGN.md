# The script engine in Rust (stream S): design

`sim/lua/simscript` evaluates the game's Paradox script: triggers, effects, script values and
weights, over the world. This folder is its Rust port. This note is the plan the stream-S core
follows and the API the wave-3 handler sessions build on (docs/rust_port.md, section 4 "Notes
for wave 2" and the handler split; section 5 for the switch, the world API and the gate).

## 1. What is ported where

| Lua | Lines | Rust | When |
|---|---|---|---|
| `simscript/eval.lua`: the walker (blocks, `if` chains, statements, scope chains, iterators, values, weights, flags, scripted triggers / effects / values) | 2.2k | `eval.rs`, `value.rs`, `resolve.rs`, `iter.rs` | core (this session) |
| `simscript/compile.lua`: the same walker as closures | 1.4k | nothing: the Rust walker is the compiled form (`tree.rs` lowers a Lua block once) | core; `compile.lua` stays for the Lua side until the Lua walker is deleted |
| eval.lua's own trigger handlers (`and`, `or`, `not`, `exists`, `has_global_flag`, ...), links and lists | (in eval.lua) | `builtin.rs` | core, the structural and hot ones; the rest stay Lua behind the fallback until their area moves |
| `simscript/db.lua` (definitions, instances) | 0.4k | `db.rs`: a cache of the Lua's instances per statement | loading stays Lua until stream X2's `stellar-script-source` is wired; instances are asked of `db.instance` once per (statement, definition) |
| `simscript/events.lua`, `host.lua` | 0.8k | `events.rs`, `host.rs` | after the core: they drive the walker (fire, options, MTTH, on_actions) and draw from the scope random |
| `engine/script` (creation, the engine's script effects) | 6.8k | `sim/src/engine/script/` | **first in wave 3, its own session** (see section 8) |
| `simscript/handlers/*.lua` | 30.5k | `handlers/<area>.rs` | wave 3, one session per area (section 5) |

## 2. The seam

The Rust core is the part **`script.core`** (`STELLAR_RUST`, store world only, as every part).
`eval.lua` ends with

```lua
if rust.has("script.core") then RUST.port["script.core"].call(M)
elseif os.getenv("STELLAR_SCRIPT_COMPILE") ~= "off" then require("simscript.compile").install(M) end
```

so it installs itself where the compiler installs itself, with the same contract (compile.lua's
header): every lookup the Lua walker makes at call time (`TRIG`, `EFF`, `LINKS`, `LISTS`,
`AMOUNTS`, `VALUE_OP`, `TVAL`, `TRIGGER_VALUES`, `M.store`, `E`, `db`'s definitions) is made at
call time in Rust too, because engine modules swap entries while they run (`economy/script.lua`'s
`script.with`, `modifiers.lua`, `ethics/script.lua`, ...). `install` replaces, through
`eval._internal.set`, the walker's locals `trigger`, `apply_ops`, `value_text`, `effect`,
`effect1` and `trigger1`, and the module's `M.trigger`, `M.trigger1`, `M.value`, `M.value_block`,
`M.value_text`, `M.weight`, `M.resolve`, `M.script_value`, `M.effect`, `M.effect1`,
`M.count_items`, `M.count_value`, `M.trigger_value`, `M.complex_trigger_modifier`. Everything else
of `eval` (its `_internal` helpers, `S`, `new_ctx`, `push`, the registries) stays a Lua table the
handlers keep using; what they call that is installed lands in Rust.

What changes for the engine: nothing in its calls. A phase in pieces stops only between two calls
into the script layer, never inside one (a Lua function called from Rust cannot yield:
`slice.tick` and the preempter's hook check `coroutine.isyieldable()`); one trigger evaluation is
microseconds.

## 3. Types

```rust
/// A scope: interned (an arena index: eval.S's `{kind, id, key}` tables, kept in one Lua table,
/// the arena) or foreign (a table a Lua module made by hand: equal only to itself).
pub enum Scope { I(u32), F(Rc<ScopeData>) }       // Scope::NONE = I(0), eval.NONE
struct ScopeData { kind: Rc<str>, has_kind: bool, id: Id, ptr: usize, foreign: Option<Table> }

/// A context (eval's ctx): a Lua ctx (read from its table each time), a push (fields from the
/// parent, as eval.push copies them) or a with_file. The Lua table (its "twin") is made only when
/// a Lua handler needs it, by eval.push / with_file on the parent's twin, and kept: from then on
/// the twin is the ctx (what the Lua sets on it, rng, broke, stays).
pub struct Ctx(Rc<CtxData>);
struct CtxData { shape: Shape, twin: OnceCell<Table>, broke: Cell<bool> }
enum Shape { Lua, Push { parent: Ctx, this: Option<Scope> }, Same { parent: Ctx, file: Value } }

/// A block of script, lowered once from its Lua table and cached by the table's address:
/// statements with their keyword lowercased, the operator, the value as text or block.
pub struct Block { stmts: Vec<Rc<Stmt>>, lua: Lh, ptr: usize, limit: Option<usize> }
pub struct Stmt { key: Rc<str>, lk: Rc<str>, op: Op, value: Val, lua: Lh, ptr: usize, memo: RefCell<Memo> }
pub enum Lh { Pin(u32), T(Table) }   // a pinned table, or a handle for one call
```

**No Lua handles in what lasts.** mlua keeps each live handle (`Table`, `String`, `Function`) in
a slot of an auxiliary Lua stack with room for about 8,000 (LuaJIT): a cache of lowered blocks
holding their tables overflowed it within the first day (a panic). So a lowered block and its
statements hold an index into the **pin table** (one Lua array of every table a block stands
for, which also keeps them alive, so a cached address is never reused); the scope arena keeps
its tables in one Lua table too; keywords, chains and value texts are Rust strings, pushed to Lua
when a table is read with them. A handle lives only for one call (a ctx's twin, a statement the
Lua passed). The pins grow with every block lowered; past 1.5 million, at the end of an
outermost call (none under way, so no index is in use), the caches are emptied and the pins
made anew (`Sx::trim`). Every block is cached at its first evaluation (the pins keep its table
anyway).

Scope and ctx coming **from Lua** (the engine's `new_ctx`, a Lua handler's `push`): a scope table
is found by its address in the arena (one hash lookup; `eval.S` never frees its tables, so an
address is never reused); a ctx table becomes a `Ctx` whose twin is that table. Scope and ctx going **to Lua**: the scope's table; the ctx's
twin, made on first need by one call to a Lua constructor (`up` / `same` the parents' twins, made
the same way).

The **script state**: flags and variables are already the world's (`engine/scriptstate.lua`:
`flags`, `variables` on the objects, the save's top-level `flags`), so Rust reads and writes them
through `M.store` while it is scriptstate's Lua and through the world API (`crate::world`) once
scriptstate is ported (a scripted flag test then costs no Lua). Global event targets,
`fired_once` and the delayed events are `eval.state` / `engine/script/event_save.lua` tables:
they move into the store with `events.rs` (a block under the world's root, as the save keeps
them), so workers can read them.

## 4. The walker

`eval.rs` is eval.lua's walker, statement for statement, with compile.lua's per-statement
memos: `trigger(block, ctx, skip)` (the `if` / `else_if` / `else` chains, `holding`, `if_chain`),
`trigger1` (TRIG, then a scope chain, `any_` / `count_`, a scripted trigger, a flag, a property,
a miss), `effect` / `effect1` / `iterate_effect` (EFF, event effects, scopes, `every_` / `random_`
/ `ordered_`, scripted effects, flags, unmodelled, a miss; `break`), `apply_ops` / `value_text` /
`mathexpr` / `script_value` / `weight` / `complex_trigger_modifier`, `resolve`. The order of
every evaluation, `miss()`, `sync()` and draw is the Lua's: the gate compares every day's world
and the draw count, and `STELLAR_SCRIPT_CHECK=1` (section 7) every evaluation.

Numbers are `f64` with the Lua's operations in the Lua's order (`floor(x + 0.5)`, `%` as Lua's
`a - floor(a/b)*b`, `tonumber` as `crate::world::lua_tonumber`).

## 5. Handlers: the registry and the fallback

```rust
// sim/src/script/handlers/mod.rs, all(): one line per area
crate::script::builtin::register(&mut b);      // eval.lua's own (core_trigger, core_effect ...)
// runtime::register(&mut b); starbase::register(&mut b); ...

// sim/src/script/handlers/runtime.rs: one area, one file (plain fns: TrigFn, EffFn, LinkFn, ListFn)
pub fn register(b: &mut Builder) {
    b.trigger("is_country_type", is_country_type);   // fn(&Sx, &Stmt, &Ctx) -> R<bool>
    b.effect("add_resource", add_resource);          // fn(&Sx, &Stmt, &Ctx) -> R<()>
    b.link("owner", owner);                          // fn(&Sx, Option<&Scope>, &Ctx) -> R<Option<Scope>>
    b.list("owned_planet", owned_planet);            // fn(&Sx, Option<&Scope>, &Ctx) -> R<Vec<Scope>>
}
```

Not built yet: `trigger_value` and `value_op` registrations (TRIGGER_VALUES / TVAL / VALUE_OP
are read from the Lua at call time; the first session that ports one adds the registration).
A `core_*` registration (eval.lua's own) is installed only while the registry still holds
eval.lua's function (`_internal.own`, taken before the area modules load): where an area module
replaced it, the area's Lua stays.

`sx: &Sx` is what a handler may use: the world (`sx.world()`), the walker
(`sx.trigger(block, ctx)`, `sx.effect`, `sx.value(val, ctx, e)`, `sx.weight`, `sx.resolve(text,
ctx, e)`, `sx.push(ctx, scope)`, `sx.scope(kind, id)`), the engine's E (`sx.e_call("has_modifier",
(kind, id, text))` until stream E ports it; `sx.sync()` before a read), the script state
(`sx.has_flag`, `sx.getvar`, ...), the draws (`sx.rand()`, the scope random), `sx.miss(...)`,
and `sx.lua()` for anything else of the Lua that remains.

Each registration is a part of its own for the switch: `trigger:<keyword>`, `effect:<keyword>`,
`link:<keyword>`, `list:<keyword>`, `value:<keyword>` (`STELLAR_RUST=trigger:is_country_type`,
`STELLAR_RUST=trigger:*`, ...). When the core installs, it puts a **shim** in the Lua registry
for every selected one (`TRIG[k] = <a Lua function that calls the Rust handler>`), so a Lua
caller (a handler, `script.with`'s wrapper) reaches the Rust one too, and remembers the shim as
the entry's own. **Dispatch**, at every statement: the walker reads `TRIG[lk]` (one table read,
the statement's interned keyword) and

- the shim it put there: calls the Rust handler directly (no Lua);
- any other function (a handler not ported yet, eval.lua's own, an engine module's wrapper): the
  **fallback**, a call into Lua with the statement's table, the ctx's twin and `lk`, its result
  taken as Lua takes it (anything but `nil` / `false` holds);
- nothing: the rest of `trigger1` (scope, iterator, scripted, flag, property, miss).

The same for `EFF`, `LINKS` (`link(cur, ctx)`), `LISTS` (`f(sc, ctx)` -> a Lua list of scope
tables), `AMOUNTS` (`{list, weight}`), `VALUE_OP`, `TVAL` / `TRIGGER_VALUES` and `M.property`.

**A handler session** (wave 3, one area): writes `handlers/<area>.rs` from `handlers/<area>.lua`,
registers it (one line in `handlers/mod.rs`), runs the gate with `--rust script.core,trigger:...`
(or `script.core,*` for all its names) against `--base script.core` (the core alone: the area's
Lua behind the fallback), then deletes the area's Lua (5.9). Its engine calls go through
`sx.e_call` until the engine module is Rust. No session edits `eval.rs`; a helper two areas need
goes in `sx` (one session adds it, says so in the status table).

## 6. Draws and errors

- The synchronized generator: the walker draws through `E.rand` as the Lua does (`sx.e_call("rand")`,
  `E.rand` -> `RUST.rand`), so the order of draws is the Lua's. The scope random
  (`engine/script/scope_random.lua`, `eval.scope_iter`) lives on the ctx twins (`ctx.rng`) while
  creation.lua has it; `iterate_effect` calls `M.scope_iter`'s begin / draw / element on the twins.
- A Lua error inside a handler propagates through the Rust walker to the engine's `pcall` with its
  message (an `mlua::Error` re-raised as the Lua raised it). The gate compares phase errors' text.

## 7. Checking

- **The gate** (docs/rust_port.md 5.4): `parity <save> 40 --rust script.core --base none`, every
  day's world, the draws and the gamestate identical to the all-Lua run.
- **`STELLAR_SCRIPT_CHECK=1`** (planned, **not built**): every trigger block, value, weight and
  chain the engine asks of Rust also run by the Lua walker (`eval._internal.trigger_tree`, ...)
  and the results compared (compile.lua's check mode, with Rust as the compiled side). The core
  did not need it (identical at the first gate); the first handler session that needs to find a
  first wrong answer builds it.

## 8. engine/script

`engine/script` (6.8k lines of Lua: `creation`, `objects*`, `runtime`, `event_save`,
`scope_random`) is Rust since 2026-12-11 (`sim/src/engine/script`, docs/rust_port.md section 6);
the Lua is deleted. The modules are served through `package.preload` under their old names, keep
their exported functions and module fields (`stats`, `errors`, `defer`, `modifiers_changed`, ...
stay Lua tables that other Lua reads and writes), and register the same appliers in
`engine.systems.effects`. They are not part of `script.core`: the core and the Lua handlers both
call them as before (from Rust, through `sx.lua()` and the module's functions). Reads of store
blocks are Rust (`lw.rs`); every write goes through `engine.world`'s Lua writers, so the store and
the table world behave as they did, store-world quirks included (see the bugs kept in the status
row).

## 9. Cost

Measured on humanorder3 2200.01.01 (10 days, store world, all Lua): about 200,000 trigger
statements a day, 35,000 calls into the script layer a day from the engine (`trigger` from events
and jobs, `new_ctx`, `weight`, `value`), and few effects (6 a day). The script layer is about 30%
of the Lua's samples. Of the statements that reach a handler, two thirds are eval.lua's own
(`or`, `not`, `exists`, `has_global_flag`, `has_modifier`, `hidden_trigger`, `nor`), one third
`handlers/runtime.lua` (`is_country_type`, `has_ethic`, `has_trait`, `is_ai`) and a few percent
the rest. With the core in Rust and the handlers in Lua, each engine call pays a Lua-to-Rust entry
and each Lua handler a Rust-to-Lua call (docs/rust_port.md 5.7: 40-90 ns, plus a ctx twin made
once per pushed scope that reaches a Lua handler); the core is expected to be about as fast as the
compiled Lua until the hot handlers (`runtime`) and `E`'s reads are Rust. The status table
(docs/rust_port.md section 6) has the measured timings.

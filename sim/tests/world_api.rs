//! The Rust world API (sim/src/world) against the Lua it replaces, on a loaded save in the store
//! world (`STELLAR_WORLD=store`):
//!
//! - `lua_tonumber` against Lua's `tonumber`, on every interned string and on edge cases;
//! - `number_text` against `core.lua`'s `number_text` (`string.format`), and `lua_tostring` against
//!   `tostring`, on many doubles;
//! - `World::write_world` against `engine.world.write()`, byte for byte;
//! - `World::objects` / `World::all` against `W.ids` and `W.bids`, for every store.
//!
//! Skipped when the Stellaris install or the save is not there (`STELLARIS_DIR`, `STELLAR_SAVE`).
//!
//!   cargo test --release --test world_api -- --nocapture

use stellar_sim::mlua::{Function, Value as LuaValue};
use stellar_sim::world::objects::store_name;
use stellar_sim::world::{lua_tonumber, lua_tostring, number_text, World};
use stellar_sim::{save, Runtime};

/// The same number, NaN equal to NaN (any sign: LuaJIT's NaNs are not canonical).
fn same(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits(),
        _ => false,
    }
}

/// The doubles the number writers are checked on: integers, decimals near the rounding edges, big
/// and small magnitudes, the specials, and random bit patterns.
fn doubles() -> Vec<f64> {
    let mut v = vec![
        0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 0.1, 0.2, 0.3, 1.0 / 3.0, 2.999999, 2.999995, 2.9999949, 0.000005, 0.0000049,
        1e14, 1e15, 1e16, 1e17, 1e21, 1e-4, 1e-5, 1e-300, 123456.789, 99999999999999.9, 2f64.powi(53), 2f64.powi(63),
        -(2f64.powi(63)), 2f64.powi(64), f64::MAX, f64::MIN_POSITIVE, 5e-324, f64::INFINITY, f64::NEG_INFINITY,
    ];
    for i in -2000..2000 {
        v.push(i as f64 / 1000.0);
        v.push(i as f64 * 0.1);
        v.push(i as f64 / 7.0);
        v.push(i as f64 * 12345.6789);
    }
    // xorshift: finite random doubles of every magnitude, and values with few decimals
    let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..20000 {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let d = f64::from_bits(s);
        if d.is_finite() {
            v.push(d);
        }
        v.push((s % 100_000_000) as f64 / 1000.0 - 50_000.0);
    }
    v
}

const EDGES: &[&str] = &[
    "", " ", "inf", "-inf", "+inf", "INF", "infinity", "Infinity", "nan", "-nan", "NaN", "0x", "0x1F", "0X1f", "-0x10",
    "0x1.8p1", "0x.8", "1e5", "1E5", "1e", "1e+", "1e+5", "1e-5", ".5", "5.", ".", "-.5", "+1", "++1", "--1", "-", "+",
    " 1 ", "\t2\n", "1 2", "1_000", "0001", "00.10", "1.5.5", "1e5.5", "0b101", "12abc", "abc", "1d", "1f", "1L",
    "0x1p-2", "0b", "0b0", "0B11", "-0b1", "0b102", "0b1.1", "0b1e2", "0b00000000000000000000000000000000000000000000000000000000000000000001",
    "0b11111111111111111111111111111111111111111111111111111111111111111", "1ULL", "1i", "0x1LL", "1e400", "-1e400", "1e-400", "4.9e-324", "0.000001", "123456789012345678901234567890", "yes", "no",
];

/// The store world, sized and run as the parity gate runs it (docs/rust_port.md section 5). The
/// Lua reads its settings with the C runtime's `getenv`, which does not see `set_var` in this
/// process: without them the test runs itself again as a child process that has them.
const SETTINGS: [(&str, &str); 3] = [("STELLAR_WORLD", "store"), ("STELLAR_STORE_SCALE", "1"), ("STELLAR_WORKERS", "0")];

fn in_child() -> bool {
    if std::env::var("STELLAR_WORLD").as_deref() == Ok("store") {
        return false;
    }
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", "the_rust_world_reads_and_writes_as_the_lua", "--nocapture", "--test-threads=1"]);
    for (k, v) in SETTINGS {
        if k == "STELLAR_WORLD" || std::env::var(k).is_err() {
            c.env(k, v);
        }
    }
    let status = c.status().expect("run the test again with the store world");
    assert!(status.success(), "the test in the store world failed ({status})");
    true
}

fn load() -> Option<Runtime> {
    let game_dir = save::game_dir()?;
    let path = save::default_save()?;
    let gamestate = save::read_gamestate(&path).expect("read the save");
    let date = save::date_of(&gamestate).expect("the save's date");
    let runtime = Runtime::new(date, 7).expect("the Lua runtime");
    runtime.load(&game_dir, Some(&gamestate), None).expect("load");
    Some(runtime)
}

#[test]
fn the_rust_world_reads_and_writes_as_the_lua() {
    if in_child() {
        return;
    }
    let Some(rt) = load() else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    let store = rt.shared.borrow().store.clone().expect("the store (STELLAR_WORLD=store)");
    let world = World::new(store, Some(rt.lua.weak())).expect("the Rust world");
    let lua = &rt.lua;
    let mut failures: Vec<String> = Vec::new();

    // --- tonumber: every interned string, then the edge cases -----------------------------------
    let raw = world.raw();
    let n = raw.n_strings();
    let mut texts: Vec<Vec<u8>> = (1..n).map(|i| raw.str_bytes(i).to_vec()).collect();
    texts.extend(EDGES.iter().map(|s| s.as_bytes().to_vec()));
    let tonumber: Function = lua
        .load("return function(t) local r = {} for i = 1, #t do local v = tonumber(t[i]) r[i] = v == nil and false or v end return r end")
        .eval()
        .unwrap();
    let t = lua.create_table().unwrap();
    for (i, s) in texts.iter().enumerate() {
        t.raw_set(i + 1, lua.create_string(s).unwrap()).unwrap();
    }
    let r: stellar_sim::mlua::Table = tonumber.call(t).unwrap();
    let mut bad = 0;
    for (i, s) in texts.iter().enumerate() {
        let want = match r.raw_get::<LuaValue>(i + 1).unwrap() {
            LuaValue::Number(x) => Some(x),
            LuaValue::Integer(x) => Some(x as f64),
            _ => None,
        };
        let got = lua_tonumber(s);
        if !same(got, want) {
            bad += 1;
            if bad <= 20 {
                failures.push(format!("tonumber({:?}): Rust {got:?}, Lua {want:?}", String::from_utf8_lossy(s)));
            }
        }
    }
    eprintln!("tonumber: {} strings ({} interned), {bad} differ", texts.len(), n.saturating_sub(1));

    // --- number_text and tostring ---------------------------------------------------------------
    let values = doubles();
    let fmt: Function = lua
        .load(
            r#"return function(t)
                local S = require("engine.store.core")
                local a, b = {}, {}
                for i = 1, #t do a[i] = S.number_text(t[i]) b[i] = tostring(t[i]) end
                return a, b
            end"#,
        )
        .eval()
        .unwrap();
    let t = lua.create_sequence_from(values.iter().copied()).unwrap();
    let (a, b): (stellar_sim::mlua::Table, stellar_sim::mlua::Table) = fmt.call(t).unwrap();
    let (mut bad_text, mut bad_str, mut tiny) = (0, 0, 0);
    for (i, &v) in values.iter().enumerate() {
        // LuaJIT 2.1's own `%f` (lj_strfmt_num) writes garbage for many |v| below about 4.7e-153
        // (`string.format("%.5f", 1e-300)` is "828186723201256137.49931"); Rust writes the zero
        // C does. Such numbers are not compared (docs/rust_port.md section 5, pitfalls).
        if v != 0.0 && v.abs() < 2f64.powi(-500) {
            tiny += 1;
            continue;
        }
        let want_text: String = a.raw_get(i + 1).unwrap();
        let want_str: String = b.raw_get(i + 1).unwrap();
        let (got_text, got_str) = (number_text(v), lua_tostring(v));
        if got_text != want_text {
            bad_text += 1;
            if bad_text <= 20 {
                failures.push(format!("number_text({v:e}): Rust {got_text:?}, Lua {want_text:?}"));
            }
        }
        if got_str != want_str {
            bad_str += 1;
            if bad_str <= 20 {
                failures.push(format!("tostring({v:e}): Rust {got_str:?}, Lua {want_str:?}"));
            }
        }
    }
    eprintln!("number_text: {} doubles ({tiny} below 2^-500 not compared), {bad_text} differ; tostring: {bad_str} differ", values.len());

    // --- the objects: W.ids and W.bids --------------------------------------------------------
    let ids_of: Function = lua
        .load(
            r#"return function(name)
                local W = require("engine.store.world")
                local ids, bids, a, b = W.ids[name] or {}, W.bids[name] or {}, {}, {}
                for i, id in ipairs(ids) do a[i] = id b[i] = bids[id] or 0 end
                return a, b
            end"#,
        )
        .eval()
        .unwrap();
    let names = world.store_names();
    let mut objects = 0;
    for name in &names {
        let (a, b): (Vec<f64>, Vec<f64>) = ids_of.call(name.as_str()).unwrap();
        let want: Vec<(u32, u32)> = a.iter().zip(&b).filter(|&(_, &b)| b != 0.0).map(|(&i, &b)| (i as u32, b as u32)).collect();
        let got: Vec<(u32, u32)> = world.store_objects(name).into_iter().map(|(i, b)| (i, b.0)).collect();
        objects += got.len();
        if got != want {
            failures.push(format!("objects of {name}: Rust {} objects, Lua {} (first difference at {:?})", got.len(), want.len(),
                got.iter().zip(&want).position(|(x, y)| x != y)));
        }
        // all() takes a kind; a store's own name is its kind unless a kind maps onto it
        let ids: Vec<u32> = a.iter().map(|&i| i as u32).collect();
        if store_name(name) == name && world.all(name) != ids {
            failures.push(format!("all({name}): Rust {} ids, Lua {}", world.all(name).len(), ids.len()));
        }
    }
    let lua_names: usize = lua.load("local n = 0 for _ in pairs(require('engine.store.world').ids) do n = n + 1 end return n").eval().unwrap();
    if lua_names != names.len() {
        failures.push(format!("stores: Rust {} in the registry, Lua {} in W.ids", names.len(), lua_names));
    }
    eprintln!("objects: {} stores, {objects} objects", names.len());

    // --- effects that add an item to a list block -------------------------------------------------
    // (a handle is read-only: such writes go through world.push; `list[#list + 1] = item` raised
    // "'struct' cannot be indexed with 'number'" once the store world was the default)
    let pushed: (u32, u32, String) = lua
        .load(
            r#"local world, systems = require("engine.world"), require("engine.systems")
            require("engine.script.creation")
            local id = require("engine.store.world").ids.country[1]
            local c = world.object("country", id)
            local function count(o, ...)
                for _, k in ipairs({ ... }) do o = world.field(o, k) end
                return o and #o or 0
            end
            local events0 = count(c, "timeline_events")
            local mods0 = count(c, "timed_modifier", "items")
            systems.effects.add_timeline_event({ kind = "country", id = id, definition = "test_event", date = 2200 * 360,
                targets = { { kind = "system", id = 0 } } })
            systems.effects.add_modifier({ kind = "country", id = id, source = "test_modifier", days = 30 })
            local items = world.blocks(world.field(c, "timeline_events"))
            local last = items[#items]
            return count(c, "timeline_events") - events0, count(c, "timed_modifier", "items") - mods0,
                world.field(last, "definition") .. " " .. world.field(last, "date")"#,
        )
        .eval()
        .unwrap();
    eprintln!("list items pushed: {pushed:?}");
    if pushed != (1, 1, "test_event 2200.01.01".to_string()) {
        failures.push(format!("list items pushed into store blocks: {pushed:?}, wanted (1, 1, \"test_event 2200.01.01\")"));
    }

    // --- an id used again after its object was removed ------------------------------------------
    // (W.remove leaves `id = none`; a create under that id must take the slot back, or every
    // lookup by key finds the `none` first: a 2258 save's new country 125 was not found)
    let reused: (bool, u32, bool) = lua
        .load(
            r#"local world = require("engine.world")
            local id = 900000
            world.create("country", id, { { key = { text = "name_test" }, op = "=", value = { text = "a" } } })
            world.remove("country", id)
            local c = world.create("country", id, { { key = { text = "name_test" }, op = "=", value = { text = "b" } } })
            local found = world.object("country", id)
            local n = 0
            for _, e in ipairs(world.store_blocks.country) do
                if e.op and e.key.text == tostring(id) then n = n + 1 end
            end
            local W = require("engine.store.world")
            return found ~= nil and world.field(found, "name_test") == "b", n,
                W.field(W.store_blocks.country, tostring(id)) ~= "none""#,
        )
        .eval()
        .unwrap();
    if reused != (true, 1, true) {
        failures.push(format!("an id used again: {reused:?}, wanted (true, 1, true) (found, entries under the id, its slot a block)"));
    }

    // --- the world's text -----------------------------------------------------------------------
    let want: String = lua.load("return require('engine.world').write()").eval().unwrap();
    let got = world.write_world().unwrap_or_default();
    if got != want {
        let at = got.bytes().zip(want.bytes()).position(|(x, y)| x != y).unwrap_or(got.len().min(want.len()));
        let from = at.saturating_sub(80);
        failures.push(format!(
            "write: Rust {} bytes, Lua {}; first difference at byte {at}:\n  Rust ...{:?}\n  Lua  ...{:?}",
            got.len(),
            want.len(),
            &got[from..(at + 80).min(got.len())],
            &want[from..(at + 80).min(want.len())]
        ));
    }
    eprintln!("write: {} bytes", got.len());

    assert!(failures.is_empty(), "the Rust world differs from the Lua:\n{}", failures.join("\n"));
}

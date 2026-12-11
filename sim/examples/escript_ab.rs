//! An A/B check for `engine.script`'s appliers that no run reaches: a save loaded, a Lua chunk run
//! on the loaded world (it calls `engine.systems.effects.<name>` with chosen arguments and returns
//! a text: what each call gave), then the world written back. The port compared the Lua modules
//! with the Rust ones this way: at a05a230, the last commit with the Lua, `STELLAR_ESCRIPT_LUA=1`
//! loads the Lua; run once with it and once without, and compare the two outputs and saves. The
//! chunks used are `sim/tools/escript_ab/*.lua`.
//!
//!   sim\cargo_msvc.cmd run --release --example escript_ab -- <save.sav> <chunk.lua> <out-prefix>
//!
//! Writes `<out-prefix>.txt` (the chunk's text and the objects report) and `<out-prefix>.gamestate`.
//! The game folder is `STELLARIS_DIR`.

use stellar_sim::mlua::{Function, Table, Value};
use stellar_sim::{save, Runtime};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: escript_ab <save.sav> <chunk.lua> <out-prefix>");
        std::process::exit(2);
    }
    let game_dir = std::env::var("STELLARIS_DIR").expect("STELLARIS_DIR");
    let gamestate = save::read_gamestate(&args[0]).expect("read the save");
    let date = save::date_of(&gamestate).expect("the save's date");
    let runtime = Runtime::new(date, 0).expect("the Lua runtime");
    runtime.load(&game_dir, Some(&gamestate), None).expect("engine.load");
    drop(gamestate);
    let chunk = std::fs::read_to_string(&args[1]).expect("read the chunk");
    let lua = &runtime.lua;
    let out: String = match lua.load(&chunk).set_name(args[1].as_str()).call::<Value>(()) {
        Ok(Value::String(s)) => s.to_string_lossy().to_string(),
        Ok(other) => format!("(the chunk returned a {})", other.type_name()),
        Err(e) => format!("chunk error: {e}"),
    };
    let report = (|| -> stellar_sim::mlua::Result<String> {
        let require: Function = lua.globals().get("require")?;
        let objects: Table = require.call("engine.script.objects")?;
        objects.get::<Function>("report")?.call(())
    })()
    .unwrap_or_else(|e| format!("objects report failed: {e}"));
    let (text, _) = runtime.save_text().expect("the save text");
    std::fs::write(format!("{}.txt", args[2]), format!("{out}\n{report}\n")).expect("write the text");
    std::fs::write(format!("{}.gamestate", args[2]), text).expect("write the gamestate");
    println!("{out}\n{report}");
}

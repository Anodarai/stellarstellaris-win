//! The game from the vanilla file set and a save: the definitions, the world, and a month of ticks
//! that does the same thing twice. Skipped when the Stellaris install or the save is not there.

use stellar_sim::{save, Runtime, Simulation};

fn load() -> Option<Runtime> {
    let game_dir = save::game_dir()?;
    let path = save::default_save()?;
    let gamestate = save::read_gamestate(&path).expect("read the save");
    let date = save::date_of(&gamestate).expect("the save's date");
    let runtime = Runtime::new(date, 7).expect("the Lua runtime");
    runtime.load(&game_dir, Some(&gamestate), None).expect("load");
    Some(runtime)
}

/// What a run leaves that must not depend on anything but the input: the date, the RNG's
/// position, every country's stockpile, and the script layer's counts.
fn fingerprint(sim: &Simulation) -> String {
    let lua: String = sim
        .runtime
        .eval(
            r#"
            local world, eval = require("engine.world"), require("simscript.eval")
            local parts = {}
            for _, id in ipairs(world.all("country")) do
                parts[#parts + 1] = id .. ":" .. tostring(E.resource(id, "energy")) .. "/" .. tostring(E.resource(id, "minerals"))
            end
            local s = eval.stats
            return table.concat(parts, ",") .. "|" .. tostring(s.fired_total) .. "|" .. tostring(s.script) .. "|" ..
                tostring(s.engine) .. "|" .. tostring(E.stats.applied)
            "#,
        )
        .expect("fingerprint");
    format!("{:?}|{}|{}", sim.date(), sim.runtime.rng.borrow_mut().next_int(), lua)
}

#[test]
fn the_vanilla_files_and_the_save_load() {
    let Some(rt) = load() else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    let (folders, defs, events, countries, planets, pop_groups): (u32, u32, u32, u32, u32, u32) = rt
        .eval(
            r#"
            local defs, world, db = require("engine.defs"), require("engine.world"), require("simscript.db")
            local n = 0
            for _, c in pairs(defs.counts) do n = n + c end
            return #defs.order, n, #db.event_list, #world.all("country"), #world.all("planet"), #world.all("pop_group")
            "#,
        )
        .expect("counts");
    println!("{folders} folders, {defs} definitions, {events} events; {countries} countries, {planets} planets, {pop_groups} pop groups");
    assert!(folders > 150, "common/ has about 200 database folders");
    assert!(defs > 10_000);
    assert!(events > 5_000);
    assert!(countries > 10 && planets > 1_000 && pop_groups > 100);
    // the world answers from the save: the player's stockpile and capital
    let (energy, capital): (f64, Option<u32>) =
        rt.eval(r#"local w = require("engine.world") return E.resource(0, "energy"), w.field(w.object("country", 0), "capital")"#).expect("reads");
    assert!(energy > 0.0);
    assert!(capital.is_some());
    // owners the save keeps only through starbases and fleets (world.index)
    let (systems_owned, fleets_owned): (u32, u32) = rt
        .eval(r#"local w, n, m = require("engine.world"), 0, 0
            for _ in pairs(w.system_owner) do n = n + 1 end
            for _ in pairs(w.fleet_owner) do m = m + 1 end
            return n, m"#)
        .expect("owners");
    println!("{systems_owned} systems and {fleets_owned} fleets with an owner");
    assert!(systems_owned > 100 && fleets_owned > systems_owned);
}

/// A country's `owner` is the country (CCountry::GetOwnerID), so `has_councilor` (`exists = owner`,
/// then `owner = { any_owned_leader = ... }`) holds wherever a leader holds the seat; before, it
/// failed everywhere and paragon.605 made the four gestalt nodes again every month. And a leader's
/// `set_owner` (CLeader::SetOwner) takes it out of its owner's `owned_leaders` and appends it.
#[test]
fn a_country_owns_itself_and_set_owner_moves_a_leader() {
    let Some(rt) = load() else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    let (seated, holds, moved): (i64, i64, String) = rt
        .eval(
            r#"
            local world, eval, pdx = require("engine.world"), require("simscript.eval"), require("pdxscript")
            local objects = require("engine.script.objects")
            local owner = assert(pdx.parse("exists = owner  owner = { is_same_value = root }", "t"))
            local checks = {}
            for _, d in ipairs(objects.ordered("common/governments/councilors")) do
                checks[#checks + 1] = {
                    assert(pdx.parse("any_owned_leader = { is_councilor = yes is_councilor_type = " .. d[1] .. " }", "t")),
                    assert(pdx.parse("has_councilor = { COUNCILOR = " .. d[1] .. " }", "t")),
                }
            end
            -- seated: (country, type) pairs with a leader in the seat; holds: has_councilor agrees
            local seated, holds = 0, 0
            for _, cid in ipairs(world.all("country")) do
                local ctx = eval.new_ctx(eval.S("country", cid))
                assert(eval.trigger(owner, ctx), "country " .. cid .. " is not its own owner")
                for _, ch in ipairs(checks) do
                    local d, s = eval.trigger(ch[1], ctx), eval.trigger(ch[2], ctx)
                    if d then seated = seated + 1 end
                    if d == s then holds = holds + 1 end
                end
            end
            holds = holds - (#world.all("country") * #checks - seated)
            -- the player's first leader: set_owner = owner moves it to the end of owned_leaders
            local c = world.object("country", 0)
            local ids = {}
            for _, v in ipairs(world.list(world.field(c, "owned_leaders"))) do ids[#ids + 1] = tonumber(v) end
            local first = ids[1]
            eval.effect(assert(pdx.parse("set_owner = owner", "t")), eval.new_ctx(eval.S("leader", first)))
            local after = {}
            for _, v in ipairs(world.list(world.field(c, "owned_leaders"))) do after[#after + 1] = tonumber(v) end
            local l = world.object("leader", first)
            return seated, holds, #ids .. " " .. #after .. " " .. tostring(after[#after] == first) .. " "
                .. tostring(tonumber(world.field(l, "country")) == 0)
            "#,
        )
        .expect("owner checks");
    println!("{seated} council seats held; has_councilor agrees on all but {}; set_owner: {moved}", seated - holds);
    assert!(seated > 0);
    assert_eq!(seated, holds);
    let parts: Vec<&str> = moved.split(' ').collect();
    assert_eq!(parts[0], parts[1], "set_owner kept the list's length");
    assert_eq!(&parts[2..], ["true", "true"]);
}

/// Every country's stockpile of every resource, and the stores' sizes, as text.
fn state_of(rt: &Runtime) -> String {
    rt.eval(
        r#"
        local world = require("engine.world")
        local parts = {}
        for _, store in ipairs({ "country", "planet", "pop_group", "leader", "fleet", "ship", "system" }) do
            parts[#parts + 1] = store .. "=" .. #world.all(store)
        end
        for _, id in ipairs(world.all("country")) do
            local res = world.path(world.object("country", id), "modules", "standard_economy_module", "resources")
            local r = {}
            for _, e in ipairs(type(res) == "table" and res or {}) do
                if e.op then r[#r + 1] = e.key.text .. ":" .. e.value.text end
            end
            parts[#parts + 1] = id .. "{" .. table.concat(r, ",") .. "}"
        end
        return table.concat(parts, " ")
        "#,
    )
    .expect("state")
}

#[test]
fn a_save_written_after_a_month_loads_back() {
    let Some(rt) = load() else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    let mut sim = Simulation::new(rt);
    sim.run_days(31);
    let meta = save::read_meta(&save::default_save().unwrap()).expect("meta");
    let out = std::env::temp_dir().join("stellar_sim_month.sav");
    let out = out.to_str().unwrap();
    let date = sim.write_save(out, Some(&meta)).expect("write");

    let gamestate = save::read_gamestate(out).expect("read back");
    assert_eq!(save::date_of(&gamestate), Some(sim.date()));
    // the head the game reads back: the tick within the day, the generator as it is now
    assert_eq!(save::tick_of(&gamestate), Some(sim.tick_count()));
    let r = sim.runtime.rng.borrow();
    assert_eq!(save::random_of(&gamestate), Some((r.seed, r.position)));
    drop(r);
    // the meta: dated today, the rest the world's
    let written_meta = save::read_meta(out).expect("meta back");
    assert!(written_meta.contains(&format!("\ndate=\"{date}\"\n")), "{written_meta}");
    assert!(written_meta.contains("\nmeta_fleets="), "{written_meta}");
    let text = gamestate.clone();
    let back = Runtime::new(sim.date(), 7).expect("runtime");
    back.load(&save::game_dir().unwrap(), Some(&gamestate), None).expect("load back");
    assert_eq!(state_of(&back), state_of(&sim.runtime));
    println!("{date}: {} bytes of gamestate, read back the same", text.len());
}

#[test]
fn a_month_from_the_save_is_deterministic() {
    let (Some(a), Some(b)) = (load(), load()) else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    let (mut a, mut b) = (Simulation::new(a), Simulation::new(b));
    a.run_days(31);
    b.run_days(31);
    assert!(a.errors.is_empty(), "{:?}", a.errors);
    let (fa, fb) = (fingerprint(&a), fingerprint(&b));
    assert_eq!(fa, fb);
    println!("{}", a.runtime.report());
}

// engine.newgame.galaxy and engine.newgame.lanes as game creation calls them (sim/src/newgame_galaxy.rs
// over crates/stellar-newgame): every step from the parameters to the hyperlanes on made-up
// scenarios (elliptical, two arms, a ring; clustered and random starts), each run's results
// written out in full and its FNV-1a hash compared with the one the deleted Lua modules gave
// (computed in one VM next to the Rust ones before the Lua was deleted; see
// crates/stellar-newgame/README.md). With NEWGAME_LUA set to a folder holding copies of
// galaxy.lua and lanes.lua, the test runs them too and compares the texts.

use std::path::Path;

use stellar_sim::mlua::{Function, Lua, Table};

const SCRIPT: &str = r##"
local rng = require("engine.newgame.rng")
return function(galaxy, lanes, kind)
    local sc = {
        num_stars = kind == "ring" and 260 or 200, radius = 200, num_nebulas = 2, nebula_size = 60, nebula_min_dist = 100,
        cluster_radius = 90, cluster_distance_from_core = 120,
        cluster_count = { method = "one_every_x_empire", value = 1, max = 3 },
        max_hyperlane_distance = 50, num_hyperlanes_max = 3,
        home_system_partitions = { max_systems = 15, min_systems = 8, min_bridges = 2, max_bridges = 4, method = "breadth_first" },
        open_space_partitions = { max_systems = 10, min_systems = 4, min_bridges = 2, max_bridges = 4, method = "depth_first" },
    }
    local shape = { core_radius_perc = 0.3, num_stars_core_perc = 0, stars_min_dist = 10, num_arms = 0,
        countries_ideal_sq = 5625, countries_min_sq = 2500 }
    local cfg = { empires = 4, clustered = true, player_locations = "normal", num_hyperlanes = 1 }
    if kind == "spiral" then
        shape.num_arms = 2
        shape.arms = { tightness_winding = 1.1, width = 80, fuzz = 25, seperation = 180 }
        cfg.num_hyperlanes = 0.5
    elseif kind == "ring" then
        shape.core_radius_perc = 0.2
        shape.ring = { width = 0.5, offset = 0.4 }
        cfg.player_locations = "random"
        cfg.num_hyperlanes = 2
        sc.home_system_partitions.method = "depth_first"
        sc.open_space_partitions.method = "breadth_first"
    end
    local inputs = { scenario = sc, shape = shape, config = cfg }
    local r = rng.stream(kind == "ring" and 7 or 42)
    local game = { systems = {}, defines = {}, global = rng.new(99, 5) }
    local names = 0
    game.params = galaxy.parameters(inputs, r)
    galaxy.stars(inputs, r, game)
    galaxy.nebulas(inputs, r, game, kind ~= "ring" and function() names = names + 1; return "N" .. names end or nil)
    galaxy.galactic_map(game)
    galaxy.clusters(inputs, r, game)
    galaxy.place_empires(inputs, r, game)
    lanes.partition(inputs, r, game)
    galaxy.resource_clusters(inputs, r, game)
    lanes.hyperlanes(inputs, game)
    local out = {}
    local function put(...)
        local t = { ... }
        for i = 1, select("#", ...) do t[i] = tostring(t[i]) end
        out[#out + 1] = table.concat(t, " ")
    end
    local keys = {}
    for k, v in pairs(game.params) do keys[#keys + 1] = k .. "=" .. tostring(v) end
    table.sort(keys)
    put("params", table.concat(keys, ","))
    put("game", game.star_attempts, game.star_failure, #game.systems, string.format("%.17g", game.galaxy_radius),
        game.core_radius, game.lane_stats, r.draws, r.position, game.global.draws)
    for _, s in ipairs(game.systems) do
        local l = {}
        for _, x in ipairs(s.lanes) do l[#l + 1] = x.to .. "/" .. string.format("%.17g", x.length) .. (x.bridge and "b" or "") end
        local cl = {}
        for k in pairs(s.clusters or {}) do cl[#cl + 1] = k end
        table.sort(cl)
        put("s", s.id, string.format("%.17g %.17g", s.x, s.y), s.rx, s.ry, s.arm, s.partition, s.nebula and s.nebula.name,
            table.concat(s.neighbors, ","), table.concat(l, ","), table.concat(cl, ","))
    end
    for _, n in ipairs(game.nebulas) do put("n", n.name, n.x, n.y, n.radius, table.concat(n.systems, ",")) end
    for _, c in ipairs(game.clusters) do put("c", c.id, c.rx, c.ry, c.x, c.y, c.radius, table.concat(c.objects, ",")) end
    put("homes", table.concat(game.home_systems, ","))
    for _, p in ipairs(game.partitions) do
        put("p", p.id, p.seed.id, p.desired, p.desired_bridges, p.bridges, p.arm, p.home, table.concat(p.systems, ","),
            table.concat(p.neighbors, ","), game.partition_of[p.seed.id])
    end
    return table.concat(out, "\n")
end
"##;

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// The hashes the Lua modules gave, per kind.
const LUA: [(&str, u64); 3] = [("elliptical", 0x526975bffa15865b), ("spiral", 0x6582226a6056b108), ("ring", 0xee86008dfb75cdfc)];

#[test]
fn galaxy_and_lanes_as_the_lua_gave_them() {
    let lua = Lua::new();
    stellar_sim::newgame::register(&lua).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("lua").to_string_lossy().replace('\\', "/");
    lua.load(format!("package.path = [[{root}/?.lua;{root}/?/init.lua]]")).exec().unwrap();
    let run: Function = lua.load(SCRIPT).eval().unwrap();
    let galaxy: Table = lua.load("return require('engine.newgame.galaxy')").eval().unwrap();
    let lanes: Table = lua.load("return require('engine.newgame.lanes')").eval().unwrap();
    // the Lua modules' copies, when given: run next to the Rust ones, compared text for text
    let copies: Option<(Table, Table)> = std::env::var("NEWGAME_LUA").ok().map(|d| {
        let d = d.replace('\\', "/");
        (
            lua.load(format!("return dofile([[{d}/galaxy.lua]])")).eval().unwrap(),
            lua.load(format!("return dofile([[{d}/lanes.lua]])")).eval().unwrap(),
        )
    });
    let mut bad = Vec::new();
    for (kind, want) in LUA {
        let text: String = run.call((galaxy.clone(), lanes.clone(), kind)).unwrap();
        let h = fnv(&text);
        println!("{kind}: {} lines, hash {h:#018x}", text.lines().count());
        if let Some((g, l)) = &copies {
            let lua_text: String = run.call((g.clone(), l.clone(), kind)).unwrap();
            if lua_text != text {
                let line = text.lines().zip(lua_text.lines()).position(|(a, b)| a != b);
                bad.push(format!("{kind}: differs from the Lua copy at line {line:?}"));
            } else {
                println!("{kind}: the same as the Lua copy");
            }
        }
        if h != want {
            bad.push(format!("{kind}: hash {h:#018x}, the Lua's {want:#018x}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("
"));
}

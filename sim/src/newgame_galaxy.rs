//! `engine.newgame.galaxy` and `engine.newgame.lanes` (were `sim/lua/engine/newgame/galaxy.lua`
//! and `lanes.lua`), served by `crates/stellar-newgame` (`galaxy`, `lanes`) under the same names.
//! The steps read and write the same fields of `game` as the Lua did, and they draw through the
//! Lua streams (`r:below`, `r:int`, `fixed.u(r)`, `game.global:int()`), so the draws stay where
//! the rest of game creation (still Lua) and its trace (`NEWGAME_TRACE`) see them.
//!
//! ```lua
//! local galaxy = require("engine.newgame.galaxy")
//! game.params = galaxy.parameters(inputs, r)
//! galaxy.stars(inputs, r, game)          -- game.systems[i] = { id, x, y, rx, ry, ... }
//! galaxy.nebulas(inputs, r, game, take_name)
//! galaxy.galactic_map(game)              -- system.neighbors, game.galaxy_radius
//! galaxy.clusters(inputs, r, game)       -- game.clusters (start clusters)
//! galaxy.place_empires(inputs, r, game)  -- game.home_systems
//! galaxy.resource_clusters(inputs, r, game)
//! galaxy.radius(game); galaxy.new_system(game, x, y)
//! local lanes = require("engine.newgame.lanes")
//! lanes.partition(inputs, r, game)       -- game.partitions, game.partition_of, system.partition
//! lanes.hyperlanes(inputs, game)         -- system.lanes (two draws of game.global)
//! lanes.add(a, b, length, bridge)        -- a lane both ways
//! ```
//!
//! Tables are made with the Lua constructors' keys, in their order and size, so that `pairs()`
//! over them goes as before. A system's id is its index in `game.systems` (checked).

use mlua::{Function, Lua, MultiValue, ObjectLike, Table, Value};
use stellar_newgame::fixed::{self, ONE};
use stellar_newgame::galaxy::{self, Arms, Config, Params, Scenario, Shape};
use stellar_newgame::lanes::{self, Partition, Settings, Sys};
use stellar_newgame::rng::Draw;

/// Registers the two modules in `package.preload`.
pub fn register(lua: &Lua) -> mlua::Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    preload.set("engine.newgame.galaxy", lua.create_function(|lua, _: MultiValue| galaxy_module(lua))?)?;
    preload.set("engine.newgame.lanes", lua.create_function(|lua, _: MultiValue| lanes_module(lua))?)?;
    Ok(())
}

fn require(lua: &Lua, name: &str) -> mlua::Result<Table> {
    lua.globals().get::<Function>("require")?.call(name)
}

/// The draws of a Lua stream. A Lua error stops the draws (each then gives 0) and is returned by
/// [`LuaDraw::finish`].
struct LuaDraw {
    r: Table,
    u: Option<Function>,
    err: Option<mlua::Error>,
}

impl LuaDraw {
    /// The generator's stream `r` (with `fixed.u`).
    fn stream(lua: &Lua, r: Table) -> mlua::Result<LuaDraw> {
        let u = require(lua, "engine.newgame.fixed")?.get::<Function>("u")?;
        Ok(LuaDraw { r, u: Some(u), err: None })
    }
    /// The global stream (`game.global`; `int` only).
    fn global(r: Table) -> LuaDraw {
        LuaDraw { r, u: None, err: None }
    }
    fn take(&mut self, f: impl FnOnce(&Table, Option<&Function>) -> mlua::Result<f64>) -> f64 {
        if self.err.is_some() {
            return 0.0;
        }
        match f(&self.r, self.u.as_ref()) {
            Ok(v) => v,
            Err(e) => {
                self.err = Some(e);
                0.0
            }
        }
    }
    fn finish(self) -> mlua::Result<()> {
        match self.err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Draw for LuaDraw {
    fn int(&mut self) -> f64 {
        self.take(|r, _| r.call_method("int", ()))
    }
    fn below(&mut self, n: f64) -> f64 {
        self.take(|r, _| r.call_method("below", n))
    }
    fn u(&mut self) -> f64 {
        self.take(|r, u| match u {
            Some(u) => u.call(r.clone()),
            None => Err(mlua::Error::runtime("fixed.u on the global stream")),
        })
    }
}

fn num_or(t: &Table, k: &str, default: f64) -> mlua::Result<f64> {
    Ok(t.get::<Option<f64>>(k)?.unwrap_or(default))
}

fn read_scenario(inputs: &Table) -> mlua::Result<Scenario> {
    let sc: Table = inputs.get("scenario")?;
    let cc: Table = sc.get("cluster_count")?;
    Ok(Scenario {
        num_stars: sc.get("num_stars")?,
        radius: sc.get("radius")?,
        num_nebulas: sc.get("num_nebulas")?,
        nebula_size: sc.get("nebula_size")?,
        nebula_min_dist: sc.get("nebula_min_dist")?,
        cluster_radius: sc.get("cluster_radius")?,
        cluster_distance_from_core: sc.get("cluster_distance_from_core")?,
        cluster_method: cc.get::<Option<String>>("method")?.unwrap_or_default(),
        cluster_value: cc.get("value")?,
        cluster_max: cc.get("max")?,
    })
}

fn read_shape(inputs: &Table) -> mlua::Result<Shape> {
    let sh: Table = inputs.get("shape")?;
    let arms = match sh.get::<Value>("arms")? {
        Value::Table(a) => Some(Arms {
            tightness_winding: a.get("tightness_winding")?,
            width: a.get("width")?,
            fuzz: a.get("fuzz")?,
            seperation: a.get("seperation")?,
        }),
        _ => None,
    };
    let ring = match sh.get::<Value>("ring")? {
        Value::Table(r) => Some((r.get("width")?, r.get("offset")?)),
        _ => None,
    };
    Ok(Shape {
        num_stars_core_perc: sh.get("num_stars_core_perc")?,
        core_radius_perc: sh.get("core_radius_perc")?,
        stars_min_dist: sh.get("stars_min_dist")?,
        num_arms: sh.get("num_arms")?,
        arms,
        ring,
        countries_ideal_sq: sh.get("countries_ideal_sq")?,
        countries_min_sq: sh.get("countries_min_sq")?,
    })
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

fn read_config(inputs: &Table) -> mlua::Result<Config> {
    let cfg: Table = inputs.get("config")?;
    Ok(Config {
        empires: num_or(&cfg, "empires", 0.0)?,
        clustered: truthy(&cfg.get::<Value>("clustered")?),
        player_locations_random: cfg.get::<Option<String>>("player_locations")?.as_deref() == Some("random"),
    })
}

/// `game.params` as the Lua's `galaxy.parameters` built it (the keys in its order).
fn params_table(lua: &Lua, p: &Params) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("num_stars", p.num_stars)?;
    t.set("num_core", p.num_core)?;
    t.set("num_disk", p.num_disk)?;
    t.set("total_rad", p.total_rad)?;
    t.set("core_rad", p.core_rad)?;
    t.set("disk_rad", p.disk_rad)?;
    t.set("min_dist", p.min_dist)?;
    t.set("nebulas", p.nebulas)?;
    t.set("nebula_radius", p.nebula_radius)?;
    t.set("nebula_min_dist", p.nebula_min_dist)?;
    t.set("num_arms", p.num_arms)?;
    if let Some([rots, width, fuzz, omega, offset]) = p.arms {
        t.set("arm_rots", rots)?;
        t.set("arm_width", width)?;
        t.set("fuzz", fuzz)?;
        t.set("omega", omega)?;
        t.set("arm_rot_offset", offset)?;
    }
    if let Some((width, offset)) = p.ring {
        t.set("has_ring", true)?;
        t.set("ring_width", width)?;
        t.set("ring_offset", offset)?;
    }
    t.set("humans", p.humans)?;
    t.set("countries", p.countries)?;
    Ok(t)
}

fn read_params(game: &Table) -> mlua::Result<Params> {
    let t: Table = game.get("params")?;
    let arms = match t.get::<Option<f64>>("arm_rots")? {
        Some(rots) => Some([rots, t.get("arm_width")?, t.get("fuzz")?, t.get("omega")?, t.get("arm_rot_offset")?]),
        None => None,
    };
    let ring = if truthy(&t.get::<Value>("has_ring")?) { Some((t.get("ring_width")?, t.get("ring_offset")?)) } else { None };
    Ok(Params {
        num_stars: t.get("num_stars")?,
        num_core: t.get("num_core")?,
        num_disk: t.get("num_disk")?,
        total_rad: t.get("total_rad")?,
        core_rad: t.get("core_rad")?,
        disk_rad: t.get("disk_rad")?,
        min_dist: t.get("min_dist")?,
        nebulas: t.get("nebulas")?,
        nebula_radius: t.get("nebula_radius")?,
        nebula_min_dist: t.get("nebula_min_dist")?,
        num_arms: num_or(&t, "num_arms", 0.0)?,
        arms,
        ring,
        humans: t.get("humans")?,
        countries: t.get("countries")?,
    })
}

/// `game.systems`, each checked to have its index as its id.
fn systems(game: &Table) -> mlua::Result<Vec<Table>> {
    let list: Table = game.get("systems")?;
    let mut out = Vec::with_capacity(list.raw_len());
    for (i, s) in list.sequence_values::<Table>().enumerate() {
        let s = s?;
        let id: f64 = s.get("id")?;
        if id != i as f64 {
            return Err(mlua::Error::runtime(format!("game.systems[{}] has id {id}, not {i}", i + 1)));
        }
        out.push(s);
    }
    Ok(out)
}

fn xy(systems: &[Table]) -> mlua::Result<Vec<(f64, f64)>> {
    systems.iter().map(|s| Ok((s.get("x")?, s.get("y")?))).collect()
}

fn raw_xy(systems: &[Table]) -> mlua::Result<Vec<(f64, f64)>> {
    systems.iter().map(|s| Ok((s.get("rx")?, s.get("ry")?))).collect()
}

fn ids(lua: &Lua, list: &[usize]) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    for (i, &id) in list.iter().enumerate() {
        t.raw_set(i + 1, id)?;
    }
    Ok(t)
}

/// A new system at (x, y): the next id (`galaxy.new_system`).
fn new_system(lua: &Lua, game: &Table, x: f64, y: f64) -> mlua::Result<Table> {
    let list: Table = game.get("systems")?;
    let s = lua.create_table_with_capacity(0, 10)?;
    s.set("id", list.raw_len())?;
    s.set("x", x)?;
    s.set("y", y)?;
    s.set("rx", fixed::from(x))?;
    s.set("ry", fixed::from(y))?;
    s.set("planets", lua.create_table()?)?;
    s.set("lanes", lua.create_table()?)?;
    s.set("belts", lua.create_table()?)?;
    s.set("flags", lua.create_table()?)?;
    s.set("index", 0)?;
    list.raw_set(list.raw_len() + 1, s.clone())?;
    Ok(s)
}

/// `game.galaxy_radius`: the farthest system from the centre (`galaxy.radius`).
fn radius(game: &Table) -> mlua::Result<()> {
    let all = systems(game)?;
    game.set("galaxy_radius", galaxy::radius(&xy(&all)?))
}

/// `s.clusters = s.clusters or {}; s.clusters[id] = true`
fn add_cluster(lua: &Lua, s: &Table, id: &str) -> mlua::Result<()> {
    let set = match s.get::<Value>("clusters")? {
        Value::Table(t) => t,
        _ => {
            let t = lua.create_table()?;
            s.set("clusters", t.clone())?;
            t
        }
    };
    set.set(id, true)
}

fn tonumber(lua: &Lua, v: Value) -> mlua::Result<Option<f64>> {
    lua.globals().get::<Function>("tonumber")?.call(v)
}

fn galaxy_module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "parameters",
        lua.create_function(|lua, (inputs, r): (Table, Table)| {
            let (sc, shape, cfg) = (read_scenario(&inputs)?, read_shape(&inputs)?, read_config(&inputs)?);
            let mut d = LuaDraw::stream(lua, r)?;
            let p = galaxy::parameters(&sc, &shape, &cfg, &mut d);
            d.finish()?;
            params_table(lua, &p)
        })?,
    )?;
    m.set(
        "stars",
        lua.create_function(|lua, (_inputs, r, game): (Table, Table, Table)| {
            let p = read_params(&game)?;
            let defines: Table = game.get("defines")?;
            let dummies = tonumber(lua, defines.get("GALAXY_GENERATION_CENTER_DUMMY_POINTS")?)?.unwrap_or(256.0);
            let iterations = tonumber(lua, defines.get("GALAXY_GENERATION_RELAX_ITERATIONS")?)?.unwrap_or(1.0);
            game.set("star_attempts", 0)?;
            let mut d = LuaDraw::stream(lua, r)?;
            let out = galaxy::stars(&p, &mut d, dummies, iterations);
            d.finish()?;
            game.set("star_attempts", out.attempts)?;
            if let Some(f) = out.failure {
                game.set("star_failure", f)?;
            }
            for (x, y, arm) in out.systems {
                let s = new_system(lua, &game, x, y)?;
                s.set("arm", arm)?;
            }
            game.set("core_radius", p.core_rad / ONE)?;
            radius(&game)
        })?,
    )?;
    m.set(
        "nebulas",
        lua.create_function(|lua, (_inputs, r, game, take_name): (Table, Table, Table, Option<Function>)| {
            let p = read_params(&game)?;
            let list = lua.create_table()?;
            game.set("nebulas", list.clone())?;
            let all = systems(&game)?;
            let raw = raw_xy(&all)?;
            let mut in_nebula: Vec<bool> = all.iter().map(|s| s.get::<Value>("nebula").map(|v| truthy(&v))).collect::<mlua::Result<_>>()?;
            let mut d = LuaDraw::stream(lua, r)?;
            let mut name_err: Option<mlua::Error> = None;
            let made = galaxy::nebulas(&p, &raw, &mut in_nebula, &mut d, &mut |k| {
                let name = match (&take_name, &name_err) {
                    (Some(f), None) => match f.call::<Value>(()) {
                        Ok(v) => v,
                        Err(e) => {
                            name_err = Some(e);
                            Value::Nil
                        }
                    },
                    _ => Value::Nil,
                };
                if truthy(&name) {
                    Ok(name)
                } else {
                    lua.create_string(format!("Nebula {}", k + 1)).map(Value::String)
                }
            });
            d.finish()?;
            if let Some(e) = name_err {
                return Err(e);
            }
            for nb in made {
                let s = &all[nb.centre];
                let n = lua.create_table_with_capacity(0, 6)?;
                n.set("x", s.get::<Value>("x")?)?;
                n.set("y", s.get::<Value>("y")?)?;
                n.set("rx", s.get::<Value>("rx")?)?;
                n.set("ry", s.get::<Value>("ry")?)?;
                n.set("radius", nb.radius)?;
                let members = lua.create_table()?;
                n.set("systems", members.clone())?;
                n.set("name", nb.name?)?;
                for (i, &t) in nb.systems.iter().enumerate() {
                    members.raw_set(i + 1, t)?;
                    all[t].set("nebula", n.clone())?;
                }
                list.raw_set(list.raw_len() + 1, n)?;
            }
            Ok(())
        })?,
    )?;
    m.set(
        "galactic_map",
        lua.create_function(|lua, game: Table| {
            let all = systems(&game)?;
            let core = num_or(&game, "core_radius", 0.0)?;
            let neighbors = galaxy::galactic_map(&xy(&all)?, core);
            for (s, list) in all.iter().zip(&neighbors) {
                s.set("neighbors", ids(lua, list)?)?;
            }
            radius(&game)
        })?,
    )?;
    m.set("radius", lua.create_function(|_, game: Table| radius(&game))?)?;
    m.set("new_system", lua.create_function(|lua, (game, x, y): (Table, f64, f64)| new_system(lua, &game, x, y))?)?;
    m.set(
        "clusters",
        lua.create_function(|lua, (inputs, _r, game): (Table, Value, Table)| {
            let sc = read_scenario(&inputs)?;
            let p = read_params(&game)?;
            let list = lua.create_table()?;
            game.set("clusters", list.clone())?;
            let all = systems(&game)?;
            for c in galaxy::clusters(&sc, &p, &raw_xy(&all)?) {
                let t = lua.create_table_with_capacity(0, 7)?;
                t.set("id", c.id.as_str())?;
                t.set("rx", c.rx)?;
                t.set("ry", c.ry)?;
                t.set("x", c.rx / ONE)?;
                t.set("y", c.ry / ONE)?;
                t.set("radius", c.radius)?;
                let objects = lua.create_table()?;
                t.set("objects", objects.clone())?;
                for (i, &s) in c.objects.iter().enumerate() {
                    objects.raw_set(i + 1, s)?;
                    add_cluster(lua, &all[s], &c.id)?;
                }
                list.raw_set(list.raw_len() + 1, t)?;
            }
            Ok(())
        })?,
    )?;
    m.set(
        "place_empires",
        lua.create_function(|lua, (inputs, r, game): (Table, Table, Table)| {
            let (shape, cfg) = (read_shape(&inputs)?, read_config(&inputs)?);
            let p = read_params(&game)?;
            let all = systems(&game)?;
            let clusters: Vec<Vec<usize>> = game
                .get::<Table>("clusters")?
                .sequence_values::<Table>()
                .map(|c| c?.get::<Table>("objects")?.sequence_values::<usize>().collect())
                .collect::<mlua::Result<_>>()?;
            let mut d = LuaDraw::stream(lua, r)?;
            let homes = galaxy::place_empires(&cfg, &shape, &p, &clusters, &xy(&all)?, &mut d);
            d.finish()?;
            game.set("home_systems", ids(lua, &homes)?)
        })?,
    )?;
    m.set(
        "resource_clusters",
        lua.create_function(|lua, (_inputs, r, game): (Value, Table, Table)| {
            let all = systems(&game)?;
            let mut d = LuaDraw::stream(lua, r)?;
            let members = galaxy::resource_clusters(&xy(&all)?, &mut d);
            d.finish()?;
            for (s, id) in members {
                add_cluster(lua, &all[s], &id)?;
            }
            Ok(())
        })?,
    )?;
    Ok(m)
}

fn read_settings(t: &Table) -> mlua::Result<Settings> {
    let method = t.get::<Option<String>>("method")?;
    Ok(Settings {
        depth_first: method.as_deref() == Some("depth_first"),
        breadth_first: method.as_deref() == Some("breadth_first"),
        min_systems: t.get("min_systems")?,
        max_systems: t.get("max_systems")?,
        min_bridges: t.get("min_bridges")?,
        max_bridges: t.get("max_bridges")?,
    })
}

fn lane_systems(all: &[Table]) -> mlua::Result<Vec<Sys>> {
    all.iter()
        .map(|s| {
            let neighbors = match s.get::<Value>("neighbors")? {
                Value::Table(t) => t.sequence_values::<usize>().collect::<mlua::Result<_>>()?,
                _ => Vec::new(),
            };
            Ok(Sys {
                x: s.get("x")?,
                y: s.get("y")?,
                arm: s.get::<Option<f64>>("arm")?.unwrap_or(-1.0),
                neighbors,
                partition: s.get("partition")?,
            })
        })
        .collect()
}

/// `lanes.add`: a lane both ways (no duplicate check, as the game).
fn add_lane(lua: &Lua, a: &Table, b: &Table, length: f64, bridge: bool) -> mlua::Result<()> {
    if a.to_pointer() == b.to_pointer() {
        return Ok(());
    }
    for (from, to) in [(a, b), (b, a)] {
        let list: Table = from.get("lanes")?;
        let l = lua.create_table_with_capacity(0, 3)?;
        l.set("to", to.get::<Value>("id")?)?;
        l.set("length", length)?;
        if bridge {
            l.set("bridge", true)?;
        }
        list.raw_set(list.raw_len() + 1, l)?;
    }
    Ok(())
}

fn lanes_module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "partition",
        lua.create_function(|lua, (inputs, r, game): (Table, Table, Table)| {
            let sc: Table = inputs.get("scenario")?;
            let cfg: Table = inputs.get("config")?;
            let (home, open) = (read_settings(&sc.get("home_system_partitions")?)?, read_settings(&sc.get("open_space_partitions")?)?);
            let maxd: f64 = sc.get("max_hyperlane_distance")?;
            let density = num_or(&cfg, "num_hyperlanes", 1.0)?;
            let all = systems(&game)?;
            let homes: Vec<usize> = match game.get::<Value>("home_systems")? {
                Value::Table(t) => t.sequence_values::<usize>().collect::<mlua::Result<_>>()?,
                _ => Vec::new(),
            };
            let mut d = LuaDraw::stream(lua, r)?;
            let out = lanes::partition(&lane_systems(&all)?, &homes, &home, &open, maxd, density, &mut d);
            d.finish()?;
            let parts = lua.create_table()?;
            for p in &out.parts {
                let t = lua.create_table_with_capacity(0, 9)?;
                t.set("id", p.id)?;
                t.set("seed", all[p.seed].clone())?;
                t.set("systems", ids(lua, &p.systems)?)?;
                t.set("desired", p.desired)?;
                t.set("desired_bridges", p.desired_bridges)?;
                t.set("bridges", p.bridges)?;
                t.set("arm", p.arm)?;
                t.set("neighbors", ids(lua, &p.neighbors)?)?;
                t.set("home", p.home)?;
                parts.raw_set(p.id + 1, t)?;
            }
            let status = lua.create_table()?;
            for (sid, pid) in out.status.iter().enumerate() {
                if let Some(pid) = pid {
                    status.set(sid, *pid)?;
                }
            }
            game.set("partitions", parts)?;
            game.set("partition_of", status)?;
            for (s, pid) in all.iter().zip(&out.status) {
                s.set("partition", *pid)?;
            }
            Ok(())
        })?,
    )?;
    m.set(
        "hyperlanes",
        lua.create_function(|lua, (inputs, game): (Table, Table)| {
            let sc: Table = inputs.get("scenario")?;
            let cfg: Table = inputs.get("config")?;
            let maxd: f64 = sc.get("max_hyperlane_distance")?;
            let density = num_or(&cfg, "num_hyperlanes", 1.0)?;
            let max_density = num_or(&sc, "num_hyperlanes_max", 3.0)?;
            let all = systems(&game)?;
            for s in &all {
                s.set("lanes", lua.create_table()?)?;
            }
            let part_tables: Vec<Table> = match game.get::<Value>("partitions")? {
                Value::Table(t) => t.sequence_values::<Table>().collect::<mlua::Result<_>>()?,
                _ => Vec::new(),
            };
            let mut parts: Vec<Partition> = part_tables
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    Ok(Partition {
                        id: i,
                        seed: 0,
                        systems: Vec::new(),
                        desired: 0.0,
                        desired_bridges: t.get("desired_bridges")?,
                        bridges: t.get("bridges")?,
                        arm: -1.0,
                        neighbors: Vec::new(),
                        home: false,
                    })
                })
                .collect::<mlua::Result<_>>()?;
            let mut global = LuaDraw::global(game.get("global")?);
            let out = lanes::hyperlanes(&lane_systems(&all)?, &mut parts, maxd, density, max_density, &mut global);
            global.finish()?;
            for l in &out.lanes {
                add_lane(lua, &all[l.a], &all[l.b], l.length, l.bridge)?;
            }
            for (t, p) in part_tables.iter().zip(&parts) {
                t.set("bridges", p.bridges)?;
            }
            if let Some(stats) = out.stats {
                game.set("lane_stats", stats)?;
            }
            Ok(())
        })?,
    )?;
    m.set(
        "add",
        lua.create_function(|lua, (a, b, length, bridge): (Table, Table, f64, Value)| add_lane(lua, &a, &b, length, truthy(&bridge)))?,
    )?;
    Ok(m)
}

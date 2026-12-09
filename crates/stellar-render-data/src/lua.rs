//! The readers served to the Lua that remains, under the module names of the Lua files they
//! replaced (`render.gfx`, `render.models`, `render.particles`, `render.portraits`,
//! `render.newgame_dlc`), with the same table shapes: `package.preload`, so a reload that clears
//! `package.loaded` finds them again. Rust callers do not go through Lua: what a module's `load`
//! reads is kept in the state ([`gfx_of`], [`models_of`], [`particles_of`], [`portraits_of`]) and
//! they take it from there. This file goes when the last Lua caller does.
//!
//! The tables are the Lua modules' (`gfx.lua`, `models.lua`, `particles.lua`, `portraits.lua`,
//! `newgame_dlc.lua`; the oracle in `tests/oracle.rs` compared them), except:
//! * `render.portraits.db` keeps the portraits', groups' and selectors' parsed blocks in Rust: its
//!   tables give `true` for each key (no Lua caller reads a block);
//! * a portrait (`leader`, `ruler`, `species`) has no `def` block (`inset` reads it by `key`);
//! * `models.planet_entity` and `models.scan` are not served (no caller).

use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Result, Table, Value};
use pdxscript::{Builder, Op};

use crate::{dlc, gfx, models, particles, portraits, textureset};

/// What `render.gfx`'s `load` read last in a state.
pub struct GfxData(pub Arc<gfx::Gfx>);
/// What `render.models`' `load` read last in a state.
pub struct ModelsData(pub Arc<models::Models>);
/// What `render.particles`' `load` read last in a state.
pub struct ParticlesData(pub Arc<particles::Particles>);
/// The portrait database of a state (read at its first use).
pub struct PortraitsData(pub Arc<portraits::Portraits>);
struct DlcData(Arc<dlc::Dlc>);

pub fn gfx_of(lua: &Lua) -> Option<Arc<gfx::Gfx>> {
    lua.app_data_ref::<GfxData>().map(|d| d.0.clone())
}

pub fn models_of(lua: &Lua) -> Option<Arc<models::Models>> {
    lua.app_data_ref::<ModelsData>().map(|d| d.0.clone())
}

pub fn particles_of(lua: &Lua) -> Option<Arc<particles::Particles>> {
    lua.app_data_ref::<ParticlesData>().map(|d| d.0.clone())
}

pub fn portraits_of(lua: &Lua) -> Option<Arc<portraits::Portraits>> {
    lua.app_data_ref::<PortraitsData>().map(|d| d.0.clone())
}

/// The modules in `package.preload` of `lua`.
pub fn register(lua: &Lua) -> Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    preload.set("render.gfx", lua.create_function(|lua, _: MultiValue| gfx_module(lua))?)?;
    preload.set("render.models", lua.create_function(|lua, _: MultiValue| models_module(lua))?)?;
    preload.set("render.particles", lua.create_function(|lua, _: MultiValue| particles_module(lua))?)?;
    preload.set("render.portraits", lua.create_function(|lua, _: MultiValue| portraits_module(lua))?)?;
    preload.set("render.texture_set", lua.create_function(|lua, _: MultiValue| texture_set_module(lua))?)?;
    preload.set("render.newgame_dlc", lua.create_function(|lua, _: MultiValue| dlc_module(lua))?)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// helpers

fn pair(lua: &Lua, p: [f64; 2]) -> Result<Table> {
    lua.create_sequence_from(p)
}

fn strings<I: IntoIterator<Item = S>, S: AsRef<str>>(lua: &Lua, items: I) -> Result<Table> {
    let t = lua.create_table()?;
    for (i, s) in items.into_iter().enumerate() {
        t.raw_set(i + 1, lua.create_string(s.as_ref())?)?;
    }
    Ok(t)
}

fn set_opt<V: mlua::IntoLua>(t: &Table, key: &str, v: Option<V>) -> Result<()> {
    if let Some(v) = v {
        t.set(key, v)?;
    }
    Ok(())
}

fn string_of(v: Option<Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

/// Lua's `tonumber(v)` of a number or a string.
fn number_of(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Integer(n) => Some(*n as f64),
        Value::String(s) => crate::util::tonumber(&s.to_string_lossy()),
        _ => None,
    }
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

fn field(t: &Table, key: &str) -> Value {
    t.get::<Value>(key).unwrap_or(Value::Nil)
}

fn tostring(lua: &Lua, v: Value) -> Result<String> {
    let s: mlua::String = lua.globals().get::<Function>("tostring")?.call(v)?;
    Ok(s.to_string_lossy().to_string())
}

// ---------------------------------------------------------------------------------------------
// render.gfx

fn sprite_table(lua: &Lua, s: &gfx::Sprite) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 8)?;
    t.set("kind", s.kind)?;
    set_opt(&t, "texture", s.texture.as_deref())?;
    t.set("frames", s.frames)?;
    if let Some(b) = s.border {
        let bt = lua.create_table_with_capacity(0, 2)?;
        bt.set("x", b[0])?;
        bt.set("y", b[1])?;
        t.set("border", bt)?;
    }
    t.set("file", s.file.as_str())?;
    if let Some(p) = s.size {
        t.set("size", pair(lua, p)?)?;
    }
    set_opt(&t, "texture2", s.texture2.as_deref())?;
    set_opt(&t, "horizontal", s.horizontal)?;
    if s.startend {
        t.set("startend", true)?;
    }
    set_opt(&t, "sheet", s.sheet.as_deref())?;
    set_opt(&t, "default_frame", s.default_frame)?;
    set_opt(&t, "mask", s.mask.as_deref())?;
    set_opt(&t, "texture_size", s.texture_size.as_deref())?;
    for (k, p) in [
        ("bg_position", s.bg_position),
        ("bg_size", s.bg_size),
        ("symbol_position", s.symbol_position),
        ("symbol_size", s.symbol_size),
        ("mask_offset", s.mask_offset),
        ("mask_size", s.mask_size),
    ] {
        if let Some(p) = p {
            t.set(k, pair(lua, p)?)?;
        }
    }
    Ok(t)
}

fn gfx_table(lua: &Lua, db: &gfx::Gfx) -> Result<Table> {
    let out = lua.create_table()?;
    let sprites = lua.create_table_with_capacity(0, db.sprites.len())?;
    for (name, s) in &db.sprites {
        sprites.set(lua.create_string(name)?, sprite_table(lua, s)?)?;
    }
    out.set("sprites", sprites)?;
    let fonts = lua.create_table()?;
    for (name, f) in &db.fonts {
        let ft = lua.create_table_with_capacity(0, 2)?;
        ft.set("file", f.file.as_str())?;
        set_opt(&ft, "color", f.color.as_deref())?;
        fonts.set(lua.create_string(name)?, ft)?;
    }
    out.set("fonts", fonts)?;
    let colors = lua.create_table()?;
    for (name, c) in &db.textcolors {
        colors.set(lua.create_string(name)?, lua.create_sequence_from(*c)?)?;
    }
    out.set("textcolors", colors)?;
    out.set("files", db.files)?;
    let counts = lua.create_table()?;
    for (k, n) in &db.counts {
        counts.set(*k, *n)?;
    }
    out.set("counts", counts)?;
    out.set("errors", strings(lua, &db.errors)?)?;
    out.set("seconds", db.seconds)?;
    Ok(out)
}

/// `gfx.get(block, key)` of a Lua tree (the windows' walks of the trees the still-Lua script reader
/// gives): the first `key = value` of a block, the key in any case: a token's text, or a block. A
/// few Lua lines on purpose: LuaJIT runs the loop four times faster than a Rust function over
/// mlua's stack calls (0.26 against 1.03 microseconds a call, measured); it goes with those trees.
const GET: &str = r#"
return function(block, key)
    if type(block) ~= "table" then
        return nil
    end
    key = key:lower()
    for _, e in ipairs(block) do
        if e.op and e.key and e.key.text:lower() == key then
            return e.value.text or e.value
        end
    end
    return nil
end
"#;

fn gfx_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "load",
        lua.create_function(|lua, game_dir: String| {
            let db = Arc::new(gfx::Gfx::load(&game_dir));
            let t = gfx_table(lua, &db)?;
            lua.set_app_data(GfxData(db));
            Ok(t)
        })?,
    )?;
    m.set("get", lua.load(GET).set_name("=render.gfx.get").eval::<Function>()?)?;
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// render.models

fn setting_table(lua: &Lua, s: &models::Setting) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 5)?;
    t.set("shape", s.shape.as_str())?;
    set_opt(&t, "diffuse", s.diffuse.as_deref())?;
    set_opt(&t, "normal", s.normal.as_deref())?;
    set_opt(&t, "specular", s.specular.as_deref())?;
    set_opt(&t, "shader", s.shader.as_deref())?;
    Ok(t)
}

fn settings_table(lua: &Lua, list: &[models::Setting]) -> Result<Table> {
    let t = lua.create_table_with_capacity(list.len(), 0)?;
    for (i, s) in list.iter().enumerate() {
        t.raw_set(i + 1, setting_table(lua, s)?)?;
    }
    Ok(t)
}

fn attach_table(lua: &Lua, list: &[models::Attach]) -> Result<Table> {
    let t = lua.create_table_with_capacity(list.len(), 0)?;
    for (i, a) in list.iter().enumerate() {
        let at = lua.create_table_with_capacity(0, 2)?;
        at.set("locator", a.locator.as_str())?;
        at.set("entity", a.entity.as_str())?;
        t.raw_set(i + 1, at)?;
    }
    Ok(t)
}

fn state_particles_table(lua: &Lua, list: &[models::StateParticle]) -> Result<Table> {
    let t = lua.create_table_with_capacity(list.len(), 0)?;
    for (i, p) in list.iter().enumerate() {
        let pt = lua.create_table_with_capacity(0, 2)?;
        pt.set("particle", p.particle.as_str())?;
        pt.set("node", p.node.as_str())?;
        t.raw_set(i + 1, pt)?;
    }
    Ok(t)
}

fn mesh_table(lua: &Lua, m: &models::Mesh) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 6)?;
    t.set("name", m.name.as_str())?;
    t.set("file", m.file.as_str())?;
    t.set("scale", m.scale)?;
    t.set("settings", settings_table(lua, &m.settings)?)?;
    t.set("source", m.source.as_str())?;
    let a = lua.create_table()?;
    for (id, ty) in &m.animations {
        a.set(lua.create_string(id)?, lua.create_string(ty)?)?;
    }
    t.set("animations", a)?;
    Ok(t)
}

fn entity_table(lua: &Lua, e: &models::Entity) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 14)?;
    t.set("name", e.name.as_str())?;
    set_opt(&t, "pdxmesh", e.pdxmesh.as_deref())?;
    set_opt(&t, "clone", e.clone.as_deref())?;
    t.set("scale", e.scale)?;
    t.set("settings", settings_table(lua, &e.settings)?)?;
    t.set("attach", attach_table(lua, &e.attach)?)?;
    t.set("source", e.source.as_str())?;
    t.set("particles", state_particles_table(lua, &e.particles)?)?;
    set_opt(&t, "bloom_factor", e.bloom_factor)?;
    set_opt(&t, "recolor_crunch", e.recolor_crunch)?;
    set_opt(&t, "playback_rate", e.playback_rate)?;
    set_opt(&t, "uv_speed", e.uv_speed)?;
    if let Some(d) = e.uv_dir {
        t.set("uv_dir", pair(lua, d)?)?;
    }
    Ok(t)
}

/// A set of definitions into the tables of a db (the portraits' over the others').
fn merge_part(lua: &Lua, db: &Table, part: &models::Part) -> Result<()> {
    let meshes: Table = db.get("meshes")?;
    for (name, m) in &part.meshes {
        meshes.set(lua.create_string(name)?, mesh_table(lua, m)?)?;
    }
    let entities: Table = db.get("entities")?;
    for (name, e) in &part.entities {
        entities.set(lua.create_string(name)?, entity_table(lua, e)?)?;
    }
    let anims: Table = db.get("anims")?;
    for (name, file) in &part.anims {
        anims.set(lua.create_string(name)?, lua.create_string(file)?)?;
    }
    db.set("files", db.get::<f64>("files")? + part.files as f64)?;
    db.set("errors", db.get::<f64>("errors")? + part.errors as f64)?;
    Ok(())
}

/// `models.portraits(db)`: the portraits' meshes and entities added to the db, once.
fn models_portraits(lua: &Lua, db: &Table, m: &models::Models) -> Result<()> {
    if truthy(&field(db, "portraits_read")) {
        return Ok(());
    }
    db.set("portraits_read", true)?;
    merge_part(lua, db, m.portraits())
}

fn describe_table(lua: &Lua, d: &models::Described) -> Result<Table> {
    let t = lua.create_table()?;
    t.set("name", d.name.as_str())?;
    t.set("kind", if d.kind == models::Kind::Entity { "entity" } else { "pdxmesh" })?;
    t.set("pdxmesh", d.pdxmesh.as_str())?;
    t.set("scale", d.scale)?;
    t.set("attach", attach_table(lua, &d.attach)?)?;
    if d.kind == models::Kind::Entity {
        t.set("particles", state_particles_table(lua, &d.particles)?)?;
    }
    set_opt(&t, "bloom_factor", d.bloom_factor)?;
    set_opt(&t, "playback_rate", d.playback_rate)?;
    set_opt(&t, "uv_speed", d.uv_speed)?;
    if let Some(p) = d.uv_dir {
        t.set("uv_dir", pair(lua, p)?)?;
    }
    set_opt(&t, "recolor_crunch", d.recolor_crunch)?;
    t.set("file", d.file.as_str())?;
    set_opt(&t, "idle_anim", d.idle_anim.as_deref())?;
    t.set("dirs", strings(lua, &d.dirs)?)?;
    t.set("settings", settings_table(lua, &d.settings)?)?;
    Ok(t)
}

fn models_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "load",
        lua.create_function(|lua, game_dir: String| {
            let models = Arc::new(models::Models::load(&game_dir));
            let db = lua.create_table()?;
            db.set("meshes", lua.create_table_with_capacity(0, models.main.meshes.len())?)?;
            db.set("entities", lua.create_table_with_capacity(0, models.main.entities.len())?)?;
            db.set("anims", lua.create_table()?)?;
            db.set("files", 0)?;
            db.set("errors", 0)?;
            db.set("game_dir", game_dir.as_str())?;
            merge_part(lua, &db, &models.main)?;
            db.set("seconds", models.seconds)?;
            lua.set_app_data(ModelsData(models));
            Ok(db)
        })?,
    )?;
    m.set(
        "portraits",
        lua.create_function(|lua, db: Table| {
            if let Some(m) = models_of(lua) {
                models_portraits(lua, &db, &m)?;
            }
            Ok(db)
        })?,
    )?;
    m.set(
        "describe",
        lua.create_function(|lua, (db, name): (Table, String)| -> Result<MultiValue> {
            let Some(m) = models_of(lua) else { return Err(mlua::Error::runtime("render.models: load first")) };
            if m.entity(&name).is_none() && m.mesh(&name).is_none() && name.contains("portrait") {
                models_portraits(lua, &db, &m)?;
            }
            match m.describe(&name) {
                Ok(d) => Ok(MultiValue::from_iter([Value::Table(describe_table(lua, &d)?)])),
                Err(why) => Ok(MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&why)?)])),
            }
        })?,
    )?;
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// render.particles

fn numbers_table(lua: &Lua, n: &particles::Numbers) -> Result<Table> {
    let t = lua.create_sequence_from(n.values.iter().copied())?;
    set_opt(&t, "curve", n.curve.as_deref())?;
    Ok(t)
}

fn subsystem_table(lua: &Lua, s: &particles::Subsystem) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 24)?;
    t.set("name", s.name.as_str())?;
    t.set("max_amount", s.max_amount)?;
    t.set("emitter", s.emitter.as_str())?;
    t.set("radius", numbers_table(lua, &s.radius)?)?;
    t.set("yaw", numbers_table(lua, &s.yaw)?)?;
    t.set("pitch", numbers_table(lua, &s.pitch)?)?;
    t.set("hide", s.hide)?;
    t.set("local_space", s.local_space)?;
    t.set("billboard", s.billboard)?;
    t.set("texture", s.texture.as_str())?;
    t.set("frames_x", s.frames_x)?;
    t.set("frames_y", s.frames_y)?;
    t.set("shader", s.shader.as_str())?;
    t.set("colour", lua.create_sequence_from(s.colour)?)?;
    set_opt(&t, "alpha_curve", s.alpha_curve.as_deref())?;
    t.set("life", numbers_table(lua, &s.life)?)?;
    t.set("emission", s.emission)?;
    t.set("duration", s.duration)?;
    t.set("size", numbers_table(lua, &s.size)?)?;
    t.set("rotation", numbers_table(lua, &s.rotation)?)?;
    t.set("rotation_speed", numbers_table(lua, &s.rotation_speed)?)?;
    t.set("trail", s.trail)?;
    Ok(t)
}

fn particles_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "load",
        lua.create_function(|lua, game_dir: String| {
            let p = Arc::new(particles::Particles::load(&game_dir));
            let db = lua.create_table()?;
            let effects = lua.create_table()?;
            for (name, e) in &p.effects {
                let et = lua.create_table_with_capacity(0, 2)?;
                set_opt(&et, "type", e.type_.as_deref())?;
                et.set("scale", e.scale)?;
                effects.set(lua.create_string(name)?, et)?;
            }
            db.set("effects", effects)?;
            let types = lua.create_table()?;
            for (name, subs) in &p.types {
                let st = lua.create_table_with_capacity(subs.len(), 0)?;
                for (i, s) in subs.iter().enumerate() {
                    st.raw_set(i + 1, subsystem_table(lua, s)?)?;
                }
                types.set(lua.create_string(name)?, st)?;
            }
            db.set("types", types)?;
            let curves = lua.create_table()?;
            for (name, cs) in &p.curves {
                let ct = lua.create_table()?;
                for (cname, c) in cs {
                    let t = lua.create_table_with_capacity(0, 4)?;
                    t.set("min", c.min)?;
                    t.set("max", c.max)?;
                    t.set("points", numbers_table(lua, &c.points)?)?;
                    t.set("life", c.life)?;
                    ct.set(lua.create_string(cname)?, t)?;
                }
                curves.set(lua.create_string(name)?, ct)?;
            }
            db.set("curves", curves)?;
            db.set("files", p.files)?;
            lua.set_app_data(ParticlesData(p));
            Ok(db)
        })?,
    )?;
    m.set(
        "describe",
        lua.create_function(|lua, (db, name): (Table, Value)| -> Result<MultiValue> {
            let effects: Table = db.get("effects")?;
            let e = match &name {
                Value::String(s) => effects.get::<Value>(s.clone())?,
                _ => Value::Nil,
            };
            let Value::Table(e) = e else {
                let msg = format!("no particle effect {}", tostring(lua, name)?);
                return Ok(MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&msg)?)]));
            };
            let ty: Value = e.get("type")?;
            let key: Value = if truthy(&ty) { ty.clone() } else { Value::String(lua.create_string("")?) };
            let types: Table = db.get("types")?;
            let Value::Table(subs) = types.get::<Value>(key.clone())? else {
                let msg = format!("no particle type {}", tostring(lua, ty)?);
                return Ok(MultiValue::from_iter([Value::Nil, Value::String(lua.create_string(&msg)?)]));
            };
            let curves: Table = db.get("curves")?;
            let c = match curves.get::<Value>(key)? {
                Value::Table(t) => t,
                _ => lua.create_table()?,
            };
            let out = lua.create_table()?;
            out.set("scale", e.get::<Value>("scale")?)?;
            out.set("subsystems", subs)?;
            out.set("curves", c)?;
            Ok(MultiValue::from_iter([Value::Table(out)]))
        })?,
    )?;
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// render.newgame_dlc

/// A Lua tree (pdxscript.lua's) as a document: statements, bare tokens and bare blocks.
fn lua_tree(b: &mut Builder, block: &Table) -> Result<()> {
    let mut i = 1;
    loop {
        let e: Value = block.raw_get(i)?;
        let Value::Table(e) = e else { return Ok(()) };
        i += 1;
        let op: Value = e.raw_get("op")?;
        let key: Value = e.raw_get("key")?;
        match (op, key) {
            (Value::String(op), Value::Table(k)) => {
                let key = string_of(Some(k.raw_get("text")?)).unwrap_or_default();
                let op = Op::from_bytes(&op.as_bytes()).unwrap_or(Op::Eq);
                match e.raw_get::<Value>("value")? {
                    Value::Table(v) => match v.raw_get::<Value>("text")? {
                        Value::String(t) => {
                            b.statement(key.as_str(), op, &*t.to_string_lossy());
                        }
                        _ => {
                            b.open_statement(key.as_str(), op, None);
                            lua_tree(b, &v)?;
                            b.close();
                        }
                    },
                    _ => {}
                }
            }
            _ => match e.raw_get::<Value>("text")? {
                Value::String(t) => {
                    b.value(&*t.to_string_lossy());
                }
                _ => {
                    // a bare block (a condition has a `param`: not read)
                    if e.raw_get::<Value>("param")? == Value::Nil {
                        b.open_block(None);
                        lua_tree(b, &e)?;
                        b.close();
                    }
                }
            },
        }
    }
}

fn dlc_of(lua: &Lua, game_dir: &str) -> Arc<dlc::Dlc> {
    if let Some(d) = lua.app_data_ref::<DlcData>() {
        return d.0.clone();
    }
    let d = Arc::new(dlc::Dlc::new(game_dir));
    lua.set_app_data(DlcData(d.clone()));
    d
}

fn dlc_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set("DEFAULT", strings(lua, dlc::DEFAULT)?)?;
    m.set(
        "set",
        lua.create_function(|lua, names: Option<Table>| {
            let s = lua.create_table()?;
            match names {
                Some(names) => {
                    let mut i = 1;
                    loop {
                        let n: Value = names.raw_get(i)?;
                        if n == Value::Nil {
                            break;
                        }
                        s.set(n, true)?;
                        i += 1;
                    }
                }
                None => {
                    for n in dlc::DEFAULT {
                        s.set(n, true)?;
                    }
                }
            }
            Ok(s)
        })?,
    )?;
    m.set(
        "eval",
        lua.create_function(|lua, (game_dir, set, block): (String, Table, Value)| {
            let d = dlc_of(lua, &game_dir);
            let mut names = Vec::new();
            for pair in set.pairs::<Value, Value>() {
                let (k, v) = pair?;
                if let (Value::String(k), Value::Boolean(true)) = (k, v) {
                    names.push(k.to_string_lossy().to_string());
                }
            }
            let set = dlc::DlcSet::new(Some(&names));
            Ok(match block {
                Value::String(name) => d.eval_text(&set, &name.to_string_lossy()),
                Value::Table(t) => match t.raw_get::<Value>("text")? {
                    Value::String(text) => d.eval_text(&set, &text.to_string_lossy()),
                    _ => {
                        let mut b = Builder::new();
                        lua_tree(&mut b, &t)?;
                        let doc = b.finish();
                        d.eval(&set, doc.root())
                    }
                },
                _ => true,
            })
        })?,
    )?;
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// render.portraits

fn portrait_of_lua(t: &Table) -> Option<portraits::Portrait> {
    Some(portraits::Portrait {
        key: string_of(Some(field(t, "key")))?,
        entity: string_of(Some(field(t, "entity")))?,
        texture: string_of(Some(field(t, "texture"))).unwrap_or_default(),
        clothes: string_of(Some(field(t, "clothes"))).unwrap_or_default(),
        hair: string_of(Some(field(t, "hair"))).unwrap_or_default(),
    })
}

fn portrait_table(lua: &Lua, p: &portraits::Portrait) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 5)?;
    t.set("key", p.key.as_str())?;
    t.set("entity", p.entity.as_str())?;
    t.set("texture", p.texture.as_str())?;
    t.set("clothes", p.clothes.as_str())?;
    t.set("hair", p.hair.as_str())?;
    Ok(t)
}

fn rect_of_lua(v: &Value) -> Option<portraits::Rect> {
    let Value::Table(t) = v else { return None };
    let n = |k: &str| number_of(&field(t, k)).unwrap_or(0.0);
    Some(portraits::Rect { x: n("x"), y: n("y"), w: n("w"), h: n("h") })
}

fn mode_of(v: &Value) -> Option<&'static str> {
    match string_of(Some(v.clone())).as_deref() {
        Some("close_up") => Some("close_up"),
        Some("mid_close_up") => Some("mid_close_up"),
        _ => None,
    }
}

fn inset_table(lua: &Lua, i: &portraits::Inset) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 11)?;
    t.set("kind", "sprite")?;
    t.set("path", i.path.as_str())?;
    t.set("sprite", "")?;
    t.set("texture", "")?;
    t.set("sprite_kind", "inset")?;
    t.set("frame", 1)?;
    t.set("frames", 1)?;
    t.set("x", i.x)?;
    t.set("y", i.y)?;
    t.set("w", i.w)?;
    t.set("h", i.h)?;
    Ok(t)
}

fn leader_of_lua(t: &Table) -> portraits::Leader {
    portraits::Leader {
        id: number_of(&field(t, "id")).unwrap_or(0.0),
        portrait: string_of(Some(field(t, "portrait"))),
        gender: string_of(Some(field(t, "gender"))),
        class: string_of(Some(field(t, "class"))),
        ruler: truthy(&field(t, "ruler")),
    }
}

fn design_of_lua(t: &Table) -> portraits::Design {
    let mut d = portraits::Design::default();
    if let Value::Table(r) = field(t, "ruler") {
        d.ruler = portraits::DesignRuler {
            portrait: string_of(Some(field(&r, "portrait"))),
            gender: string_of(Some(field(&r, "gender"))),
            texture: number_of(&field(&r, "texture")),
            leader_class: string_of(Some(field(&r, "leader_class"))),
            phenotype: number_of(&field(&r, "phenotype")),
            clothes: number_of(&field(&r, "clothes")),
            attachment: number_of(&field(&r, "attachment")),
        };
    }
    if let Value::Table(s) = field(t, "species") {
        d.species_portrait = string_of(Some(field(&s, "portrait")));
        d.species_gender = string_of(Some(field(&s, "gender")));
    }
    d
}

fn db_of(lua: &Lua, game_dir: &str) -> Arc<portraits::Portraits> {
    if let Some(d) = portraits_of(lua) {
        return d;
    }
    let d = Arc::new(portraits::Portraits::load(game_dir));
    lua.set_app_data(PortraitsData(d.clone()));
    d
}

fn keys_table(lua: &Lua, map: &std::collections::HashMap<String, portraits::BlockRef>) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, map.len())?;
    for k in map.keys() {
        t.set(lua.create_string(k)?, true)?;
    }
    Ok(t)
}

fn character_table(lua: &Lua, c: &portraits::Character) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 6)?;
    for (k, v) in [("w", c.w), ("h", c.h), ("scale", c.scale), ("close_up", c.close_up), ("x", c.x), ("y", c.y)] {
        t.set(k, v)?;
    }
    Ok(t)
}

fn room_table(lua: &Lua, r: &portraits::Room) -> Result<Table> {
    let t = lua.create_table_with_capacity(0, 5)?;
    for (k, v) in [("w", r.w), ("h", r.h), ("cx", r.cx), ("cy", r.cy), ("cs", r.cs)] {
        t.set(k, v)?;
    }
    Ok(t)
}

fn insert_item(lua: &Lua, items: &Table, at: Option<Value>, item: Table) -> Result<()> {
    let insert: Function = lua.globals().get::<Table>("table")?.get("insert")?;
    match at {
        Some(at) if truthy(&at) => insert.call::<()>((items.clone(), at, item)),
        _ => insert.call::<()>((items.clone(), item)),
    }
}

fn portraits_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "db",
        lua.create_function(|lua, game_dir: String| {
            let d = db_of(lua, &game_dir);
            let t = lua.create_table()?;
            t.set("portraits", keys_table(lua, &d.portraits)?)?;
            t.set("groups", keys_table(lua, &d.groups)?)?;
            t.set("selectors", keys_table(lua, &d.selectors)?)?;
            t.set("character", character_table(lua, &d.character)?)?;
            t.set("character_large", character_table(lua, &d.character_large)?)?;
            t.set("room", room_table(lua, &d.room)?)?;
            t.set("character_without_room", room_table(lua, &d.character_without_room)?)?;
            Ok(t)
        })?,
    )?;
    m.set(
        "leader",
        lua.create_function(|lua, (game_dir, l): (String, Option<Table>)| {
            let d = db_of(lua, &game_dir);
            let Some(l) = l else { return Ok(Value::Nil) };
            match d.leader(&leader_of_lua(&l)) {
                Some(p) => Ok(Value::Table(portrait_table(lua, &p)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "ruler",
        lua.create_function(|lua, (game_dir, design): (String, Option<Table>)| {
            let d = db_of(lua, &game_dir);
            let design = design.map(|t| design_of_lua(&t)).unwrap_or_default();
            match d.ruler(&design) {
                Some(p) => Ok(Value::Table(portrait_table(lua, &p)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "species",
        lua.create_function(|lua, (game_dir, design, look): (String, Option<Table>, Option<Table>)| {
            let d = db_of(lua, &game_dir);
            let design = design.map(|t| design_of_lua(&t)).unwrap_or_default();
            let look = look.map(|l| (number_of(&field(&l, "clothes")), number_of(&field(&l, "attachment"))));
            match d.species(&design, look) {
                Some(p) => Ok(Value::Table(portrait_table(lua, &p)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "inset",
        lua.create_function(|lua, (game_dir, p, icon, clip, mode): (String, Option<Table>, Option<Table>, Value, Value)| {
            let d = db_of(lua, &game_dir);
            let (Some(p), Some(icon)) = (p, icon) else { return Ok(Value::Nil) };
            let Some(p) = portrait_of_lua(&p) else { return Ok(Value::Nil) };
            let at = portraits::IconAt {
                x: number_of(&field(&icon, "x")).unwrap_or(0.0),
                y: number_of(&field(&icon, "y")).unwrap_or(0.0),
                scale: number_of(&field(&icon, "scale")),
                kind: string_of(Some(field(&icon, "type"))),
                prefix: string_of(Some(field(&icon, "prefix"))),
            };
            match d.inset(&p, &at, rect_of_lua(&clip), mode_of(&mode)) {
                Some(i) => Ok(Value::Table(inset_table(lua, &i)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "element",
        lua.create_function(|lua, (game_dir, file, window, names): (String, String, String, Table)| {
            let d = db_of(lua, &game_dir);
            let names: Vec<String> = names.sequence_values::<String>().collect::<Result<_>>()?;
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            match d.element(&file, &window, &names) {
                Some(e) => {
                    let t = lua.create_table_with_capacity(0, 7)?;
                    t.set("x", e.x)?;
                    t.set("y", e.y)?;
                    t.set("scale", e.scale)?;
                    t.set("type", e.kind.as_str())?;
                    set_opt(&t, "mode", e.mode)?;
                    set_opt(&t, "parent", e.parent.as_deref())?;
                    set_opt(&t, "clip", e.clip)?;
                    Ok(Value::Table(t))
                }
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "icon",
        lua.create_function(|lua, (game_dir, file, window): (String, String, String)| {
            let d = db_of(lua, &game_dir);
            match d.icon(&file, &window) {
                Some(i) => {
                    let t = lua.create_table_with_capacity(0, 7)?;
                    t.set("x", i.x)?;
                    t.set("y", i.y)?;
                    t.set("scale", i.scale)?;
                    t.set("clip", i.clip.as_str())?;
                    set_opt(&t, "cut", i.cut)?;
                    set_opt(&t, "mode", i.mode)?;
                    t.set("type", i.kind.as_str())?;
                    Ok(Value::Table(t))
                }
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    m.set(
        "put",
        lua.create_function(
            |lua, (game_dir, items, p, el, parent_rect, at, prefix, cut): (String, Table, Value, Value, Value, Value, Value, Value)| {
                let d = db_of(lua, &game_dir);
                let (Value::Table(p), Value::Table(el)) = (&p, &el) else { return Ok(false) };
                let Some(parent_rect) = rect_of_lua(&parent_rect) else { return Ok(false) };
                let Some(p) = portrait_of_lua(p) else { return Ok(false) };
                let element = portraits::Element {
                    x: number_of(&field(el, "x")).unwrap_or(0.0),
                    y: number_of(&field(el, "y")).unwrap_or(0.0),
                    scale: number_of(&field(el, "scale")).unwrap_or(1.0),
                    kind: string_of(Some(field(el, "type"))).unwrap_or_else(|| "character".to_string()),
                    mode: mode_of(&field(el, "mode")),
                    parent: None,
                    clip: Some(truthy(&field(el, "clip"))),
                };
                let prefix = string_of(Some(prefix));
                let Some(item) = portraits::put(&d, &p, &element, parent_rect, prefix.as_deref(), rect_of_lua(&cut)) else {
                    return Ok(false);
                };
                insert_item(lua, &items, Some(at), inset_table(lua, &item)?)?;
                Ok(true)
            },
        )?,
    )?;
    m.set(
        "card",
        lua.create_function(
            |lua, (game_dir, items, n0, rects, file, window, leader): (String, Table, f64, Table, String, String, Table)| {
                let d = db_of(lua, &game_dir);
                let mut paths = Vec::new();
                let mut i = 1;
                loop {
                    let it: Value = items.raw_get(i)?;
                    let Value::Table(it) = it else { break };
                    paths.push(string_of(Some(it.get::<Value>("path")?)).unwrap_or_default());
                    i += 1;
                }
                let mut rs = Vec::new();
                for pair in rects.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    if let (Value::String(k), Some(r)) = (k, rect_of_lua(&v)) {
                        rs.push((k.to_string_lossy().to_string(), r));
                    }
                }
                let Some((item, at)) = d.card_inset(&paths, n0 as usize, &rs, &file, &window, &leader_of_lua(&leader)) else {
                    return Ok(false);
                };
                insert_item(lua, &items, Some(Value::Number(at as f64)), inset_table(lua, &item)?)?;
                Ok(true)
            },
        )?,
    )?;
    Ok(m)
}

// ---------------------------------------------------------------------------------------------
// render.texture_set

/// `unquote`: a value as text with its quotes removed (nil and false: nothing).
fn unquote_value(lua: &Lua, v: Value) -> Result<Option<String>> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        v => Ok(Some(textureset::unquote_all(&tostring(lua, v)?))),
    }
}

/// Every string field `entity` or `frame` of a model table, any depth (at most 6 below the top).
fn entities_of(t: &Table, out: &mut std::collections::BTreeSet<String>, depth: u32) -> Result<()> {
    if depth > 6 {
        return Ok(());
    }
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        match v {
            Value::String(s) if matches!(&k, Value::String(k) if &*k.as_bytes() == b"entity" || &*k.as_bytes() == b"frame") && !s.as_bytes().is_empty() => {
                out.insert(s.to_string_lossy().to_string());
            }
            Value::Table(inner) => entities_of(&inner, out, depth + 1)?,
            _ => {}
        }
    }
    Ok(())
}

fn texture_set_module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "gui",
        lua.create_function(|lua, _: MultiValue| {
            let gfx_db: Value = lua.globals().get("RENDER_GFX")?;
            let mut textures: Vec<String> = Vec::new();
            if let Value::Table(db) = gfx_db {
                if let Value::Table(sprites) = db.get::<Value>("sprites")? {
                    for pair in sprites.pairs::<Value, Value>() {
                        if let (_, Value::Table(s)) = pair? {
                            if let Value::String(t) = s.get::<Value>("texture")? {
                                textures.push(t.to_string_lossy().to_string());
                            }
                        }
                    }
                }
            }
            Ok(textureset::gui_text(textures.iter().map(String::as_str)))
        })?,
    )?;
    m.set(
        "world",
        lua.create_function(|lua, (game_dir, player): (String, Value)| {
            let require: Function = lua.globals().get("require")?;
            let world: Table = require.call("engine.world")?;
            let system: Table = require.call("render.system")?;
            let (w_all, w_object, w_field): (Function, Function, Function) = (world.get("all")?, world.get("object")?, world.get("field")?);
            let mut out: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            let mut add = |kind: &str, name: &str| {
                let k = format!("{kind}\t{name}");
                if seen.insert(k.clone()) {
                    out.push(k);
                }
            };
            let tonum_or = |v: Value| -> Value {
                match number_of(&v) {
                    Some(n) => Value::Number(n),
                    None => v,
                }
            };
            // the player's ships' culture
            if truthy(&player) {
                let pc: Value = w_object.call(("country", player.clone()))?;
                if truthy(&pc) {
                    let f: Value = w_field.call((pc, "graphical_culture"))?;
                    if let Some(c) = unquote_value(lua, f)? {
                        if !c.is_empty() {
                            add("culture", &c);
                        }
                    }
                }
            }
            // the ships: every design's model
            let design_model: Function = system.get("design_model")?;
            let pcall: Function = lua.globals().get("pcall")?;
            let ids: Table = w_all.call("ship_design")?;
            for id in ids.sequence_values::<Value>() {
                let id = tonum_or(id?);
                let r: MultiValue = pcall.call((design_model.clone(), game_dir.as_str(), id, Value::Nil))?;
                let mut r = r.into_iter();
                if let (Some(Value::Boolean(true)), Some(Value::Table(model))) = (r.next(), r.next()) {
                    let mut set = std::collections::BTreeSet::new();
                    entities_of(&model, &mut set, 0)?;
                    for e in set {
                        add("ship", &e);
                    }
                }
            }
            // the planets and stars: their class's entity, the planet's variant
            let fs = stellar_script_source::FileSystem::of(&game_dir);
            let classes = stellar_script_source::definitions(&fs, "common/planet_classes");
            let db: Table = match lua.globals().get::<Value>("RENDER_MODELS")? {
                Value::Table(t) => t,
                _ => {
                    let models: Table = require.call("render.models")?;
                    let t: Table = models.get::<Function>("load")?.call(game_dir.as_str())?;
                    lua.globals().set("RENDER_MODELS", t.clone())?;
                    t
                }
            };
            let (entities, meshes): (Table, Table) = (db.get("entities")?, db.get("meshes")?);
            let first = |names: &[String]| -> Result<Option<String>> {
                for n in names {
                    if truthy(&entities.get::<Value>(n.as_str())?) || truthy(&meshes.get::<Value>(n.as_str())?) {
                        return Ok(Some(n.clone()));
                    }
                }
                Ok(None)
            };
            let pids: Table = w_all.call("planet")?;
            for pid in pids.sequence_values::<Value>() {
                let pid = tonum_or(pid?);
                let p: Value = w_object.call(("planet", pid))?;
                if !truthy(&p) {
                    continue;
                }
                let class = unquote_value(lua, w_field.call::<Value>((p.clone(), "planet_class"))?)?.unwrap_or_default();
                let mut base = None;
                if let Some(d) = classes.get(class.as_bytes()) {
                    base = textureset::last_entity(d.block());
                }
                if let Some(base) = base {
                    let variant = number_of(&w_field.call::<Value>((p, "entity"))?).unwrap_or(0.0) as i64;
                    let names = [format!("{base}_{:02}_entity", variant + 1), format!("{base}_01_entity"), format!("{base}_entity"), base.clone()];
                    if let Some(ent) = first(&names)? {
                        add("planet", &ent);
                    }
                }
            }
            // the species' portraits
            let d = db_of(lua, &game_dir);
            let mut keys = std::collections::BTreeSet::new();
            let sids: Table = w_all.call("species")?;
            for sid in sids.sequence_values::<Value>() {
                let sid = tonum_or(sid?);
                let s: Value = w_object.call(("species", sid))?;
                if truthy(&s) {
                    if let Some(k) = unquote_value(lua, w_field.call::<Value>((s, "portrait"))?)? {
                        if !k.is_empty() {
                            keys.insert(k);
                        }
                    }
                }
            }
            for (kind, name) in textureset::portrait_lines(&d, &keys) {
                add(kind, &name);
            }
            Ok(out.join("\n"))
        })?,
    )?;
    Ok(m)
}

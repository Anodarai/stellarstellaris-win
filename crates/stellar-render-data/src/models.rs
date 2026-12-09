//! The game's 3D model definitions, read in place from `gfx/models/**`: `objectTypes = { pdxmesh
//! = { name file scale meshsettings = { name texture_diffuse texture_normal texture_specular
//! shader } animation ... } }` in the `.gfx` files, and `entity = { name pdxmesh scale
//! meshsettings = { ... } attach = { locator = "entity" } state = { ... } }` in the `.asset`
//! files (`docs/render.md` section 7). Portraits are skipped until a portrait is asked for. Was
//! `sim/render/lua/render/models.lua` (`render.models`).
//!
//! ```no_run
//! # use stellar_render_data::models::*;
//! let db = Models::load("H:/SteamLibrary/steamapps/common/Stellaris");
//! let m = db.describe("desert_planet_01_entity");   // kind, pdxmesh, file, scale, settings, attach ...
//! ```
//!
//! Not ported: `models.planet_entity` (no caller).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

use pdxscript::{Block, Value};
use stellar_script_source::FileSystem;

use crate::util::*;

/// A pdxmesh's or an entity's `meshsettings`: the textures and shader of one shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setting {
    pub shape: String,
    pub diffuse: Option<String>,
    pub normal: Option<String>,
    pub specular: Option<String>,
    pub shader: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub file: String,
    pub scale: f64,
    pub settings: Vec<Setting>,
    pub source: String,
    /// animation id -> the animation's name (`animation = { id = "idle" type = "..." }`)
    pub animations: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attach {
    pub locator: String,
    pub entity: String,
}

/// A particle effect an entity's default state starts.
#[derive(Clone, Debug, PartialEq)]
pub struct StateParticle {
    pub particle: String,
    pub node: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    pub name: String,
    pub pdxmesh: Option<String>,
    pub clone: Option<String>,
    pub scale: f64,
    pub settings: Vec<Setting>,
    pub attach: Vec<Attach>,
    pub source: String,
    pub particles: Vec<StateParticle>,
    pub bloom_factor: Option<f64>,
    pub recolor_crunch: Option<f64>,
    /// the idle animation's speed (< 0 backwards)
    pub playback_rate: Option<f64>,
    pub uv_speed: Option<f64>,
    pub uv_dir: Option<[f64; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Entity,
    Pdxmesh,
}

/// What [`Models::describe`] gives.
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    pub kind: Kind,
    pub name: String,
    pub pdxmesh: String,
    pub file: String,
    pub scale: f64,
    /// by shape: the pdxmesh's, the entity's over them
    pub settings: Vec<Setting>,
    pub attach: Vec<Attach>,
    /// (entities only)
    pub particles: Vec<StateParticle>,
    pub bloom_factor: Option<f64>,
    pub recolor_crunch: Option<f64>,
    pub playback_rate: Option<f64>,
    pub uv_speed: Option<f64>,
    pub uv_dir: Option<[f64; 2]>,
    /// the idle animation's file
    pub idle_anim: Option<String>,
    /// the directories a texture name of the settings is looked for in: the entity's file's, the
    /// pdxmesh's file's
    pub dirs: Vec<String>,
}

/// The definitions of one set of files (the portraits' are a second one).
#[derive(Default)]
pub struct Part {
    pub meshes: HashMap<String, Mesh>,
    pub entities: HashMap<String, Entity>,
    /// animation name -> its file
    pub anims: HashMap<String, String>,
    pub files: u32,
    pub errors: u32,
}

pub struct Models {
    pub game_dir: String,
    pub main: Part,
    /// the portraits' definitions, read when one is first asked for
    portraits: OnceLock<Part>,
    pub seconds: f64,
}

// ---------------------------------------------------------------------------------------------

/// The last value of a key (in any case): a key given twice, as the game reads it [I]
/// (`mammalian_01_science_mesh`: `scale = 1.0` ... `scale = 2.8`).
fn get<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    last_any_case(b, key)
}

fn get_text(b: Block<'_>, key: &str) -> Option<String> {
    text(get(b, key))
}

/// f(block) for each block under `key` of this block.
fn each<'a>(b: Block<'a>, key: &str, mut f: impl FnMut(Block<'a>)) {
    for s in b.statements() {
        if eq_lower(s.key.text, key) {
            if let Value::Block(v) = s.value {
                f(v);
            }
        }
    }
}

/// f(block) for each block under `key` anywhere in a tree (not inside another such block, nor
/// inside meshsettings, animation or state blocks).
fn find<'a>(b: Block<'a>, key: &str, f: &mut impl FnMut(Block<'a>)) {
    for s in b.statements() {
        if let Value::Block(v) = s.value {
            if eq_lower(s.key.text, key) {
                f(v);
            } else if !(eq_lower(s.key.text, "meshsettings") || eq_lower(s.key.text, "animation") || eq_lower(s.key.text, "state")) {
                find(v, key, f);
            }
        }
    }
}

fn settings_of(b: Block<'_>) -> Vec<Setting> {
    let mut out = Vec::new();
    each(b, "meshsettings", |m| {
        let name = get_text(m, "name").unwrap_or_default();
        out.push(Setting {
            // a Maya path (a|b|cShape) names its last shape
            shape: name.rsplit('|').next().unwrap_or("").to_string(),
            diffuse: get_text(m, "texture_diffuse"),
            normal: get_text(m, "texture_normal"),
            specular: get_text(m, "texture_specular"),
            shader: get_text(m, "shader"),
        });
    });
    out
}

/// The particle effects an entity's default state starts (`default_state = "idle"`, `state = {
/// name = "idle" event = { node particle ... } }`).
fn state_particles(e: Block<'_>) -> Vec<StateParticle> {
    let want = get_text(e, "default_state").unwrap_or_else(|| "idle".to_string());
    let mut out = Vec::new();
    each(e, "state", |s| {
        if get_text(s, "name").as_deref() == Some(want.as_str()) {
            each(s, "event", |ev| {
                if let Some(p) = get_text(ev, "particle") {
                    out.push(StateParticle { particle: p, node: get_text(ev, "node").unwrap_or_default() });
                }
            });
        }
    });
    out
}

/// A file's numbers: a value, or its scripted variable (`@humanscale = 0.81` at the file's top:
/// the human portrait entities' `scale = @humanscale`).
struct Numbers(HashMap<String, f64>);

impl Numbers {
    fn of(tree: Block<'_>) -> Numbers {
        let mut vars = HashMap::new();
        for s in tree.statements() {
            if s.key.text.first() == Some(&b'@') {
                if let Value::Token(t) = s.value {
                    let k = s.key.to_str_lossy().into_owned();
                    match tonumber(&t.to_str_lossy()) {
                        Some(n) => vars.insert(k, n),
                        None => vars.remove(&k),
                    };
                }
            }
        }
        Numbers(vars)
    }

    fn get(&self, v: Option<Value<'_>>) -> Option<f64> {
        match v {
            Some(Value::Token(t)) => {
                let s = t.to_str_lossy();
                tonumber(&s).or_else(|| self.0.get(s.as_ref()).copied())
            }
            _ => None,
        }
    }

    fn text(&self, t: &str) -> Option<f64> {
        tonumber(t).or_else(|| self.0.get(t).copied())
    }
}

/// The directory of a relative path (`a/b/c.x` -> `a/b`; `""` without a slash).
fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

fn read_part(fs: &FileSystem, game_dir: &str, portraits: bool) -> Part {
    let mut part = Part::default();
    let files = |ext: &str| -> Vec<String> {
        list_files(game_dir, "gfx/models", ext).into_iter().filter(|rel| rel.contains("/portraits/") == portraits).collect()
    };
    for f in files("gfx") {
        match fs.parse(&f) {
            Ok(doc) => {
                let tree = doc.root();
                let num = Numbers::of(tree);
                part.files += 1;
                // `pdxmesh` blocks wherever they are: in objectTypes, or at the top level after a
                // brace that closes objectTypes early
                // (gfx/models/ships/aquatic_01/_aquatic_01_ships_meshes.gfx)
                find(tree, "pdxmesh", &mut |m| {
                    let Some(name) = get_text(m, "name") else { return };
                    // its animations: `animation = { id = "idle" type = "base_star_idle_animation" }`
                    let mut animations = HashMap::new();
                    each(m, "animation", |a| {
                        if let (Some(id), Some(ty)) = (get_text(a, "id"), get_text(a, "type")) {
                            animations.insert(id, ty);
                        }
                    });
                    part.meshes.insert(
                        name.clone(),
                        Mesh {
                            name,
                            file: get_text(m, "file").unwrap_or_default().replace('\\', "/"),
                            scale: num.get(get(m, "scale")).unwrap_or(1.0),
                            settings: settings_of(m),
                            source: f.clone(),
                            animations,
                        },
                    );
                });
            }
            Err(_) => part.errors += 1,
        }
    }
    for f in files("asset") {
        match fs.parse(&f) {
            Ok(doc) => {
                let tree = doc.root();
                let num = Numbers::of(tree);
                part.files += 1;
                // the animations' files: `animation = { name = "base_star_idle_animation" file =
                // "base_star_idle.anim" }` (a name beside the asset file)
                find(tree, "animation", &mut |a| {
                    if let (Some(name), Some(file)) = (get_text(a, "name"), get_text(a, "file")) {
                        let mut file = file.replace('\\', "/");
                        if !file.contains('/') {
                            file = format!("{}/{}", dir_of(&f), file);
                        }
                        part.anims.insert(name, file);
                    }
                });
                find(tree, "entity", &mut |e| {
                    let Some(name) = get_text(e, "name") else { return };
                    let mut attach = Vec::new();
                    each(e, "attach", |a| {
                        for s in a.statements() {
                            if let Value::Token(t) = s.value {
                                attach.push(Attach { locator: s.key.to_str_lossy().into_owned(), entity: t.to_str_lossy().into_owned() });
                            }
                        }
                    });
                    // game_data: the entity's shader constants (bloom_factor: vBloomFactor,
                    // uv_animation_speed, ...)
                    let gd = get(e, "game_data").and_then(|v| v.block());
                    // uv_animation_direction = { x y } (numbers or @variables)
                    let uv_dir = gd.and_then(|g| get(g, "uv_animation_direction")).and_then(|v| v.block()).map(|dir| {
                        let v: Vec<f64> = dir.tokens().filter_map(|t| num.text(&t.to_str_lossy())).collect();
                        [v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0)]
                    });
                    part.entities.insert(
                        name.clone(),
                        Entity {
                            name,
                            pdxmesh: get_text(e, "pdxmesh"),
                            clone: get_text(e, "clone"),
                            scale: num.get(get(e, "scale")).unwrap_or(1.0),
                            settings: settings_of(e),
                            attach,
                            source: f.clone(),
                            particles: state_particles(e),
                            bloom_factor: gd.and_then(|g| crate::util::num(get(g, "bloom_factor"))),
                            recolor_crunch: gd.and_then(|g| crate::util::num(get(g, "emissive_recolor_crunch"))),
                            // the idle animation's speed (< 0 backwards: "Rotation is reversed")
                            playback_rate: num.get(get(e, "playback_rate")),
                            // vUVAnimationTime's speed and vUVAnimationDir (mesh.wgsl)
                            uv_speed: gd.and_then(|g| num.get(get(g, "uv_animation_speed"))),
                            uv_dir,
                        },
                    );
                });
            }
            Err(_) => part.errors += 1,
        }
    }
    part
}

/// An entity with `clone = "other"` and no pdxmesh of its own, resolved: the other's mesh,
/// settings and attachments, its own settings over them [I].
struct Resolved {
    pdxmesh: Option<String>,
    scale: f64,
    settings: Vec<Setting>,
    attach: Vec<Attach>,
    source: String,
    particles: Vec<StateParticle>,
    bloom_factor: Option<f64>,
    playback_rate: Option<f64>,
    uv_speed: Option<f64>,
    uv_dir: Option<[f64; 2]>,
    recolor_crunch: Option<f64>,
}

impl Resolved {
    fn of(e: &Entity) -> Resolved {
        Resolved {
            pdxmesh: e.pdxmesh.clone(),
            scale: e.scale,
            settings: e.settings.clone(),
            attach: e.attach.clone(),
            source: e.source.clone(),
            particles: e.particles.clone(),
            bloom_factor: e.bloom_factor,
            playback_rate: e.playback_rate,
            uv_speed: e.uv_speed,
            uv_dir: e.uv_dir,
            recolor_crunch: e.recolor_crunch,
        }
    }
}

impl Models {
    /// `models.load(game_dir)`: the meshes and entities of every `.gfx` and `.asset` file of
    /// `gfx/models` (the game folder's), the portraits' apart.
    pub fn load(game_dir: &str) -> Models {
        let t0 = Instant::now();
        let fs = FileSystem::of(game_dir);
        let main = read_part(&fs, game_dir, false);
        Models { game_dir: game_dir.to_string(), main, portraits: OnceLock::new(), seconds: t0.elapsed().as_secs_f64() }
    }

    /// The portraits' definitions (`models.portraits`), read once.
    pub fn portraits(&self) -> &Part {
        self.portraits.get_or_init(|| read_part(&FileSystem::of(&self.game_dir), &self.game_dir, true))
    }

    /// Whether the portraits' definitions have been read.
    pub fn portraits_read(&self) -> bool {
        self.portraits.get().is_some()
    }

    fn parts(&self) -> impl Iterator<Item = &Part> {
        self.portraits.get().into_iter().chain(std::iter::once(&self.main))
    }

    /// An entity by name (the portraits' over the others', once read).
    pub fn entity(&self, name: &str) -> Option<&Entity> {
        self.parts().find_map(|p| p.entities.get(name))
    }

    pub fn mesh(&self, name: &str) -> Option<&Mesh> {
        self.parts().find_map(|p| p.meshes.get(name))
    }

    pub fn anim(&self, name: &str) -> Option<&String> {
        self.parts().find_map(|p| p.anims.get(name))
    }

    /// Files parsed and files that did not parse, of what is read so far.
    pub fn files(&self) -> u32 {
        self.parts().map(|p| p.files).sum()
    }

    pub fn errors(&self) -> u32 {
        self.parts().map(|p| p.errors).sum()
    }

    /// The names of the entities read so far, sorted.
    pub fn entity_names(&self) -> Vec<&str> {
        let mut seen: Vec<&str> = self.parts().flat_map(|p| p.entities.keys().map(String::as_str)).collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    }

    pub fn mesh_count(&self) -> usize {
        let mut n = self.main.meshes.len();
        if let Some(p) = self.portraits.get() {
            n += p.meshes.keys().filter(|k| !self.main.meshes.contains_key(*k)).count();
        }
        n
    }

    pub fn entity_count(&self) -> usize {
        let mut n = self.main.entities.len();
        if let Some(p) = self.portraits.get() {
            n += p.entities.keys().filter(|k| !self.main.entities.contains_key(*k)).count();
        }
        n
    }

    fn resolve(&self, e: &Entity, depth: u32) -> Resolved {
        if e.pdxmesh.is_some() || e.clone.is_none() || depth > 8 {
            return Resolved::of(e);
        }
        let Some(base) = self.entity(e.clone.as_deref().unwrap()) else { return Resolved::of(e) };
        let base = self.resolve(base, depth + 1);
        let mut settings = base.settings.clone();
        settings.extend(e.settings.iter().cloned());
        Resolved {
            pdxmesh: base.pdxmesh,
            scale: base.scale * e.scale,
            settings,
            attach: if !e.attach.is_empty() { e.attach.clone() } else { base.attach },
            source: e.source.clone(),
            particles: if !e.particles.is_empty() { e.particles.clone() } else { base.particles },
            bloom_factor: e.bloom_factor.or(base.bloom_factor),
            playback_rate: e.playback_rate.or(base.playback_rate),
            uv_speed: e.uv_speed.or(base.uv_speed),
            uv_dir: e.uv_dir.or(base.uv_dir),
            recolor_crunch: e.recolor_crunch.or(base.recolor_crunch),
        }
    }

    /// A model by name: an entity (its pdxmesh's file, the entity's settings over the pdxmesh's)
    /// or a pdxmesh; why not if neither.
    pub fn describe(&self, name: &str) -> Result<Described, String> {
        if self.entity(name).is_none() && self.mesh(name).is_none() && name.contains("portrait") {
            self.portraits();
        }
        let e = self.entity(name).map(|e| self.resolve(e, 0));
        let (kind, mesh, pdxmesh, scale, rest);
        match &e {
            Some(e) => {
                let Some(pm) = &e.pdxmesh else {
                    return Err(format!("entity {name}: no pdxmesh (a locator dummy or an effect)"));
                };
                let Some(m) = self.mesh(pm) else {
                    return Err(format!("entity {name}: its pdxmesh {pm} is not defined"));
                };
                kind = Kind::Entity;
                mesh = m;
                pdxmesh = pm.clone();
                scale = e.scale * m.scale;
                rest = Some(e);
            }
            None => {
                let Some(m) = self.mesh(name) else { return Err(format!("no entity or pdxmesh {name}")) };
                kind = Kind::Pdxmesh;
                mesh = m;
                pdxmesh = name.to_string();
                scale = m.scale;
                rest = None;
            }
        }
        let idle_anim = mesh.animations.get("idle").and_then(|idle| self.anim(idle)).cloned();
        let mut dirs = Vec::new();
        if let Some(e) = rest {
            dirs.push(dir_of(&e.source).to_string());
        }
        dirs.push(dir_of(&mesh.source).to_string());
        // the pdxmesh's settings, then the entity's over them (by shape)
        let mut settings: Vec<Setting> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::new();
        for s in &mesh.settings {
            match index.get(s.shape.as_str()) {
                Some(&i) => settings[i] = s.clone(),
                None => {
                    index.insert(&s.shape, settings.len());
                    settings.push(s.clone());
                }
            }
        }
        if let Some(e) = rest {
            for s in &e.settings {
                let merged = |own: &Option<String>, base: Option<&Option<String>>| own.clone().or_else(|| base.and_then(|b| b.clone()));
                let (i, base) = match index.get(s.shape.as_str()) {
                    Some(&i) => (Some(i), Some(settings[i].clone())),
                    None => (None, None),
                };
                let m = Setting {
                    shape: s.shape.clone(),
                    diffuse: merged(&s.diffuse, base.as_ref().map(|b| &b.diffuse)),
                    normal: merged(&s.normal, base.as_ref().map(|b| &b.normal)),
                    specular: merged(&s.specular, base.as_ref().map(|b| &b.specular)),
                    shader: merged(&s.shader, base.as_ref().map(|b| &b.shader)),
                };
                match i {
                    Some(i) => settings[i] = m,
                    None => {
                        index.insert(&s.shape, settings.len());
                        settings.push(m);
                    }
                }
            }
        }
        Ok(Described {
            kind,
            name: name.to_string(),
            pdxmesh,
            file: mesh.file.clone(),
            scale,
            settings,
            attach: rest.map(|e| e.attach.clone()).unwrap_or_default(),
            particles: rest.map(|e| e.particles.clone()).unwrap_or_default(),
            bloom_factor: rest.and_then(|e| e.bloom_factor),
            recolor_crunch: rest.and_then(|e| e.recolor_crunch),
            playback_rate: rest.and_then(|e| e.playback_rate),
            uv_speed: rest.and_then(|e| e.uv_speed),
            uv_dir: rest.and_then(|e| e.uv_dir),
            idle_anim,
            dirs,
        })
    }
}

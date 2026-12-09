//! The game's particle definitions, read in place from `gfx/particles/**`: `pdxparticle = { name
//! type scale }` in the `.gfx` files (a particle effect's name -> its type) and `particle = {
//! name subsystem = { ... } }` in the `.asset` files (the type's subsystems: emitter, texture,
//! colour, life, emission, size, rotation; its `animation` curves over a particle's life, which a
//! size or alpha names). The renderer draws a steady-state snapshot of a subsystem's particles
//! (`sim/render/src/particles.rs`). Was `sim/render/lua/render/particles.lua`
//! (`render.particles`).
//!
//! ```no_run
//! # use stellar_render_data::particles::*;
//! let db = Particles::load("H:/SteamLibrary/steamapps/common/Stellaris");
//! let d = db.describe("a_class_star_particle");   // Ok(Described { scale, subsystems, curves })
//! ```

use std::collections::HashMap;

use pdxscript::{Block, Value};
use stellar_script_source::FileSystem;

use crate::util::*;

/// `{ 4.510 0.000 }`, `{ 0.240,size_grow 0.160 }`, or a number alone (`life=2.000`,
/// `size=50.000,grow`): the numbers and the first curve named.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Numbers {
    pub values: Vec<f64>,
    pub curve: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subsystem {
    pub name: String,
    pub max_amount: f64,
    pub emitter: String,
    pub radius: Numbers,
    pub yaw: Numbers,
    pub pitch: Numbers,
    pub hide: bool,
    pub local_space: bool,
    pub billboard: bool,
    pub texture: String,
    pub frames_x: f64,
    pub frames_y: f64,
    pub shader: String,
    pub colour: [f64; 4],
    pub alpha_curve: Option<String>,
    pub life: Numbers,
    pub emission: f64,
    pub duration: f64,
    pub size: Numbers,
    pub rotation: Numbers,
    pub rotation_speed: Numbers,
    pub trail: bool,
}

/// A curve over the particle's life: `min + (max - min) x` the curve's points (time, value),
/// multiplying what names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub min: f64,
    pub max: f64,
    pub points: Numbers,
    pub life: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub type_: Option<String>,
    pub scale: f64,
}

/// What [`Particles::describe`] gives: an effect's scale, subsystems and curves.
#[derive(Clone, Debug)]
pub struct Described<'a> {
    pub scale: f64,
    pub subsystems: &'a [Subsystem],
    pub curves: Option<&'a HashMap<String, Curve>>,
}

#[derive(Default)]
pub struct Particles {
    pub effects: HashMap<String, Effect>,
    pub types: HashMap<String, Vec<Subsystem>>,
    pub curves: HashMap<String, HashMap<String, Curve>>,
    pub files: u32,
}

/// `"255.000,fade_in_out"` -> 255, `"fade_in_out"`: the leading run of `-`, digits and `.`, an
/// optional comma, the rest (no number and no curve where the text does not start with one).
fn number_and_curve(v: &str) -> (Option<f64>, Option<String>) {
    let end = v.bytes().position(|b| !(b == b'-' || b == b'.' || b.is_ascii_digit())).unwrap_or(v.len());
    if end == 0 {
        return (None, None);
    }
    let rest = &v[end..];
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    (tonumber(&v[..end]), if rest.is_empty() { None } else { Some(rest.to_string()) })
}

fn numbers(v: Option<Value<'_>>) -> Numbers {
    match v {
        Some(Value::Token(t)) => {
            let (n, c) = number_and_curve(&t.to_str_lossy());
            Numbers { values: vec![n.unwrap_or(0.0), 0.0], curve: c }
        }
        Some(Value::Block(b)) => {
            let mut out = Numbers::default();
            for t in b.tokens() {
                let (n, c) = number_and_curve(&t.to_str_lossy());
                out.values.push(n.unwrap_or(0.0));
                if out.curve.is_none() {
                    out.curve = c;
                }
            }
            out
        }
        None => Numbers::default(),
    }
}

fn subsystem(b: Block<'_>) -> Subsystem {
    let tex = last_exact(b, "texture");
    let col = last_exact(b, "color");
    let col_block = col.and_then(|v| v.block());
    let tex_block = tex.and_then(|v| v.block());
    let (alpha, alpha_curve) = match col_block.and_then(|c| text(last_exact(c, "alpha"))) {
        Some(a) => number_and_curve(&a),
        None => (None, None),
    };
    let colour = match col_block {
        Some(c) => [
            num(last_exact(c, "x")).unwrap_or(255.0),
            num(last_exact(c, "y")).unwrap_or(255.0),
            num(last_exact(c, "z")).unwrap_or(255.0),
            alpha.unwrap_or(255.0),
        ],
        None => [255.0; 4],
    };
    Subsystem {
        name: text(last_exact(b, "name")).unwrap_or_default(),
        max_amount: num(last_exact(b, "max_amount")).unwrap_or(0.0),
        emitter: text(last_exact(b, "emitter_type")).unwrap_or_else(|| "point".to_string()),
        radius: numbers(last_exact(b, "sphere_emitter_radius")),
        yaw: numbers(last_exact(b, "sphere_emitter_yaw")),
        pitch: numbers(last_exact(b, "sphere_emitter_pitch")),
        hide: text(last_exact(b, "hide")).as_deref() == Some("yes"),
        local_space: text(last_exact(b, "local_space")).as_deref() == Some("yes"),
        billboard: text(last_exact(b, "billboard")).as_deref() != Some("no"),
        texture: tex_block.and_then(|t| text(last_exact(t, "file"))).unwrap_or_default().replace('\\', "/"),
        frames_x: tex_block.and_then(|t| num(last_exact(t, "x"))).unwrap_or(1.0),
        frames_y: tex_block.and_then(|t| num(last_exact(t, "y"))).unwrap_or(1.0),
        shader: tex_block.and_then(|t| text(last_exact(t, "shader"))).unwrap_or_default(),
        colour,
        alpha_curve,
        life: numbers(last_exact(b, "life")),
        emission: num(last_exact(b, "emission")).unwrap_or(0.0),
        duration: num(last_exact(b, "duration")).unwrap_or(-1.0),
        size: numbers(last_exact(b, "size")),
        rotation: numbers(last_exact(b, "rotation")),
        rotation_speed: numbers(last_exact(b, "rotation_speed")),
        trail: text(last_exact(b, "trail")).as_deref() == Some("yes"),
    }
}

/// The `pdxparticle` blocks of a block, wherever they are (a statement with a block value that is
/// not one is searched inside).
fn walk(b: Block<'_>, effects: &mut HashMap<String, Effect>) {
    for s in b.statements() {
        if let Value::Block(v) = s.value {
            if s.key.text == b"pdxparticle" {
                if let Some(n) = text(last_exact(v, "name")) {
                    effects.insert(n, Effect { type_: text(last_exact(v, "type")), scale: num(last_exact(v, "scale")).unwrap_or(1.0) });
                }
            } else {
                walk(v, effects);
            }
        }
    }
}

impl Particles {
    /// `particles.load(game_dir)`: every `.gfx` then every `.asset` file of `gfx/particles` (the
    /// game folder's files, in name order), read through the game's file system.
    pub fn load(game_dir: &str) -> Particles {
        let fs = FileSystem::of(game_dir);
        let mut db = Particles::default();
        for rel in list_files(game_dir, "gfx/particles", "gfx") {
            if let Ok(doc) = fs.parse(&rel) {
                walk(doc.root(), &mut db.effects);
            }
            db.files += 1;
        }
        for rel in list_files(game_dir, "gfx/particles", "asset") {
            if let Ok(doc) = fs.parse(&rel) {
                for s in doc.root().statements() {
                    let Value::Block(v) = s.value else { continue };
                    if s.key.text != b"particle" {
                        continue;
                    }
                    let Some(n) = text(last_exact(v, "name")) else { continue };
                    let mut subs = Vec::new();
                    let mut curves = HashMap::new();
                    for x in v.statements() {
                        let Value::Block(xb) = x.value else { continue };
                        if x.key.text == b"subsystem" {
                            subs.push(subsystem(xb));
                        } else if x.key.text == b"animation" {
                            if let Some(name) = text(last_exact(xb, "name")) {
                                curves.insert(
                                    name,
                                    Curve {
                                        min: num(last_exact(xb, "minValue")).unwrap_or(0.0),
                                        max: num(last_exact(xb, "maxValue")).unwrap_or(1.0),
                                        points: numbers(last_exact(xb, "curve")),
                                        life: text(last_exact(xb, "time")).as_deref() != Some("system"),
                                    },
                                );
                            }
                        }
                    }
                    db.types.insert(n.clone(), subs);
                    db.curves.insert(n, curves);
                }
            }
            db.files += 1;
        }
        db
    }

    /// `particles.describe(db, effect)`: the effect's scale, subsystems and curves, or why not.
    pub fn describe(&self, name: &str) -> Result<Described<'_>, String> {
        let e = self.effects.get(name).ok_or_else(|| format!("no particle effect {name}"))?;
        let key = e.type_.as_deref().unwrap_or("");
        let subs = self
            .types
            .get(key)
            .ok_or_else(|| format!("no particle type {}", e.type_.as_deref().unwrap_or("nil")))?;
        Ok(Described { scale: e.scale, subsystems: subs, curves: self.curves.get(key) })
    }
}

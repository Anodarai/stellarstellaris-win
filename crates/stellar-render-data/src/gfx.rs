//! The game's sprite and font definitions, from `interface/*.gfx` and `gfx/*.gfx` (pdxscript, read
//! in place with `stellar-script-source`). Was `sim/render/lua/render/gfx.lua` (`render.gfx`).
//!
//! ```no_run
//! # use stellar_render_data::gfx::*;
//! let db = Gfx::load("H:/SteamLibrary/steamapps/common/Stellaris");
//! let s = &db.sprites["GFX_resource_energy"];   // kind, texture, frames, border, file
//! let f = &db.fonts["cg_16b"];                  // file = "gfx/fonts/cg_16b"
//! ```
//!
//! A `.gfx` file is `spriteTypes = { spriteType = { name = "GFX_x" texturefile = "gfx/..." } ... }`
//! (also `corneredTileSpriteType` with `borderSize`, `frameAnimatedSpriteType`, `progressbarType`,
//! ...) and `bitmapfonts = { bitmapfont = { name = "cg_16b" fontfiles = { "gfx/fonts/cg_16b" } } }`.
//! Keys are matched in any case (the files write both `spriteType` and `SpriteType`); a later
//! definition of a name replaces an earlier one, files in name order, `interface/` after `gfx/`.

use std::collections::HashMap;
use std::time::Instant;

use pdxscript::{Block, Value};
use stellar_script_source::FileSystem;

use crate::util::*;

/// A sprite kind as the Lua names it.
pub const KINDS: [(&str, &str); 6] = [
    ("spritetype", "spriteType"),
    ("corneredtilespritetype", "corneredTileSpriteType"),
    ("frameanimatedspritetype", "frameAnimatedSpriteType"),
    ("textspritetype", "textSpriteType"),
    ("flagspritetype", "flagSpriteType"),
    ("progressbartype", "progressbarType"),
];

/// A pair of numbers (`{ x = 1 y = 2 }` read as `{ 1, 2 }`).
pub type Pair = [f64; 2];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sprite {
    pub kind: &'static str,
    /// the texture, `\` as `/` (`texturefile`, else `textureFile1`)
    pub texture: Option<String>,
    pub frames: f64,
    /// `borderSize = { x y }`
    pub border: Option<Pair>,
    pub file: String,
    // progressbarType
    /// its full texture drawn at this size
    pub size: Option<Pair>,
    /// its second texture (progress.shader: `textureFile1` up to the progress, `textureFile2` after)
    pub texture2: Option<String>,
    pub horizontal: Option<bool>,
    /// progress_startend.shader: `textureFile1` is three rows (start cap, middle, end cap)
    pub startend: bool,
    // a sprite that is a frame of another (`sprite_sheet_sprite_type`, `default_frame`)
    pub sheet: Option<String>,
    pub default_frame: Option<f64>,
    // flagSpriteType: the parts of the frame (flag_sprite.shader's BGPos, BGSize, SymbolPos,
    // SymbolSize, MaskOffset, MaskSize), its mask and the emblems' size
    pub mask: Option<String>,
    pub texture_size: Option<String>,
    pub bg_position: Option<Pair>,
    pub bg_size: Option<Pair>,
    pub symbol_position: Option<Pair>,
    pub symbol_size: Option<Pair>,
    pub mask_offset: Option<Pair>,
    pub mask_size: Option<Pair>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub file: String,
    pub color: Option<String>,
}

#[derive(Default)]
pub struct Gfx {
    pub sprites: HashMap<String, Sprite>,
    pub fonts: HashMap<String, Font>,
    /// the colours of the `§X` codes: X = { r g b } over 255
    pub textcolors: HashMap<String, [f64; 3]>,
    pub files: u32,
    pub counts: HashMap<&'static str, u32>,
    /// the messages of the files that did not parse
    pub errors: Vec<String>,
    pub seconds: f64,
}

/// The first `key = value`, the key in any case.
fn get<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    get_any_case(b, key)
}

/// `unquote(x):gsub("\\", "/")` of a token's text.
fn path_of(v: Option<Value<'_>>) -> Option<String> {
    text(v).map(|t| unquote(&t).replace('\\', "/"))
}

fn xy(b: Block<'_>, k: &str, a: &str, c: &str) -> Option<Pair> {
    let v = get(b, k)?.block()?;
    Some([num(get(v, a)).unwrap_or(0.0), num(get(v, c)).unwrap_or(0.0)])
}

fn read_sprite(kind: &'static str, b: Block<'_>, file: &str) -> Option<(String, Sprite)> {
    let name = text(get(b, "name"))?;
    let border = get(b, "bordersize").and_then(|v| v.block());
    let texture = text(get(b, "texturefile")).or_else(|| text(get(b, "texturefile1")));
    let mut s = Sprite {
        kind,
        texture: texture.map(|t| unquote(&t).replace('\\', "/")),
        frames: num(get(b, "noofframes")).unwrap_or(1.0),
        border: border.map(|bb| [num(get(bb, "x")).unwrap_or(0.0), num(get(bb, "y")).unwrap_or(0.0)]),
        file: file.to_string(),
        ..Sprite::default()
    };
    // a progress bar's size (progressbarType `size`: its full texture drawn at it) and its second
    // texture (progress.shader: textureFile1 up to the progress, textureFile2 after it)
    if kind == "progressbarType" {
        s.size = xy(b, "size", "x", "y");
        s.texture2 = path_of(get(b, "texturefile2"));
        s.horizontal = Some(text(get(b, "horizontal")).as_deref() != Some("no"));
        // progress_startend.shader: textureFile1 is three rows (start cap, middle, end cap)
        s.startend = text(get(b, "effectfile")).is_some_and(|fx| unquote(&fx).to_ascii_lowercase().contains("progress_startend"));
    }
    // a sprite that is a frame of another (sprite_sheet_sprite_type, default_frame)
    if let Some(sheet) = text(get(b, "sprite_sheet_sprite_type")) {
        s.sheet = Some(unquote(&sheet));
        s.default_frame = Some(num(get(b, "default_frame")).unwrap_or(1.0));
    }
    if kind == "flagSpriteType" {
        s.mask = path_of(get(b, "masking_texture"));
        s.texture_size = text(get(b, "texture_size"));
        s.bg_position = xy(b, "bg_position", "x", "y");
        s.bg_size = xy(b, "bg_size", "width", "height");
        s.symbol_position = xy(b, "symbol_position", "x", "y");
        s.symbol_size = xy(b, "symbol_size", "width", "height");
        s.mask_offset = xy(b, "mask_offset", "x", "y");
        s.mask_size = xy(b, "mask_size", "width", "height");
    }
    Some((unquote(&name), s))
}

impl Gfx {
    /// `gfx.load(game_dir)`: every `.gfx` file of `gfx/`, `interface/` and the subfolders of
    /// `interface/` (as the file system lists them), in that order.
    pub fn load(game_dir: &str) -> Gfx {
        let t0 = Instant::now();
        let fs = FileSystem::of(game_dir);
        let mut db = Gfx::default();
        // gfx/*.gfx and interface/**/*.gfx (its subfolders too: game_setup/customization.gfx has the
        // empire flags)
        let mut dirs = vec!["gfx".to_string(), "interface".to_string()];
        dirs.extend(subdirs(game_dir, "interface"));
        let mut files: Vec<String> = Vec::new();
        for d in &dirs {
            files.extend(fs.files(d, Some("gfx")).iter().cloned());
        }
        for f in &files {
            let doc = match fs.parse(f) {
                Ok(d) => d,
                Err(e) => {
                    db.errors.push(String::from_utf8_lossy(e.as_bytes()).into_owned());
                    continue;
                }
            };
            db.files += 1;
            for top in doc.root().statements() {
                let Value::Block(section_block) = top.value else { continue };
                let section = top.key.to_str_lossy().to_ascii_lowercase();
                for e in section_block.statements() {
                    let Value::Block(v) = e.value else { continue };
                    let k = e.key.to_str_lossy().to_ascii_lowercase();
                    if section == "spritetypes" {
                        if let Some((_, kind)) = KINDS.iter().find(|(lower, _)| *lower == k) {
                            if let Some((name, s)) = read_sprite(kind, v, f) {
                                *db.counts.entry(s.kind).or_insert(0) += 1;
                                db.sprites.insert(name, s);
                            }
                        }
                    } else if section == "bitmapfonts" && k == "bitmapfont" {
                        // the font's files: `fontfiles = { "gfx/fonts/x" }` or `path = "gfx/fonts/x"`
                        let name = text(get(v, "name")).map(|n| unquote(&n));
                        let first = match get(v, "fontfiles") {
                            Some(Value::Block(ff)) => match ff.get(0) {
                                Some(pdxscript::Entry::Token(t)) => Some(t.to_str_lossy().into_owned()),
                                _ => text(get(v, "path")),
                            },
                            _ => text(get(v, "path")),
                        };
                        if let (Some(name), Some(first)) = (name, first) {
                            db.fonts.insert(name, Font { file: unquote(&first), color: text(get(v, "color")) });
                        }
                    } else if section == "bitmapfonts" && k == "textcolors" {
                        // the colours of §X codes: X = { r g b }
                        for c in v.statements() {
                            let Value::Block(cb) = c.value else { continue };
                            let n: Vec<f64> = cb.tokens().filter_map(|t| tonumber(&t.to_str_lossy())).collect();
                            if n.len() >= 3 {
                                db.textcolors.insert(c.key.to_str_lossy().into_owned(), [n[0] / 255.0, n[1] / 255.0, n[2] / 255.0]);
                            }
                        }
                    }
                }
            }
        }
        db.seconds = t0.elapsed().as_secs_f64();
        db
    }
}

//! A leader's portrait as an inset item of a view's layout (`sim/render/src/portraits.rs` fills it
//! with the portrait entity's meshes; `docs/windows/portraits.md`). Was
//! `sim/render/lua/render/portraits.lua` (`render.portraits`).
//!
//! The portraits (`gfx/portraits/portraits/*.txt`): `portraits = { KEY = { entity
//! character_textures = { ... } clothes_selector attachment_selector
//! custom_close_up_position_offset ... } }` and `portrait_groups = { KEY = { default leader = {
//! add = { trigger portraits = { ... } } } ... } }`; the render target's layout: `character = {
//! size = { 575 380 } entity = { orientation = center_down position = { 0 -20 } scale = 24
//! default_close_up_scale = 2 } }`.
//!
//! * [`Portraits::leader`], [`Portraits::ruler`], [`Portraits::species`]: the portrait of a
//!   leader, of an empire design's ruler and species;
//! * [`Portraits::inset`]: it as an inset item in the render target a portrait icon shows;
//! * [`Portraits::element`], [`Portraits::icon`]: where a `.gui` file places it;
//! * [`put`], [`Portraits::card_inset`]: the inset cut and placed in a view's items.
//!
//! The Lua modules that remain call it through `stellar_render_data::lua` (items are Lua tables
//! there).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use pdxscript::{Block, Document, Entry, Statement, Value};
use stellar_script_source::FileSystem;

use crate::util::*;

/// A block of a parsed file, kept: `top` is its statement's index in the file's block, `sub` the
/// index of the statement inside that statement's block (`portraits = { KEY = { ... } }`).
#[derive(Clone)]
pub struct BlockRef {
    doc: Arc<Document>,
    top: usize,
    sub: Option<usize>,
}

impl BlockRef {
    pub fn block(&self) -> Block<'_> {
        let b = match self.doc.root().get(self.top) {
            Some(Entry::Statement(Statement { value: Value::Block(b), .. })) => b,
            _ => unreachable!("a kept block is a statement's"),
        };
        match self.sub {
            None => b,
            Some(i) => match b.get(i) {
                Some(Entry::Statement(Statement { value: Value::Block(b), .. })) => b,
                _ => unreachable!("a kept block is a statement's"),
            },
        }
    }
}

/// A character render target (`character`, `character_large`): its size, the entity's scale,
/// close-up scale and position.
#[derive(Clone, Debug, PartialEq)]
pub struct Character {
    pub w: f64,
    pub h: f64,
    pub scale: f64,
    pub close_up: f64,
    pub x: f64,
    pub y: f64,
}

/// A room's render target (`room`, `character_without_room`) and the character's place and scale
/// in it (`orientation = lower_left`).
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub w: f64,
    pub h: f64,
    pub cx: f64,
    pub cy: f64,
    pub cs: f64,
}

/// A portrait: its parts.
#[derive(Clone, Debug, PartialEq)]
pub struct Portrait {
    pub key: String,
    pub entity: String,
    /// the index-th character texture
    pub texture: String,
    /// the selectors' textures for the scope
    pub clothes: String,
    pub hair: String,
}

/// A leader: `{ id, portrait, gender, class, ruler }`.
#[derive(Clone, Debug, Default)]
pub struct Leader {
    pub id: f64,
    pub portrait: Option<String>,
    pub gender: Option<String>,
    pub class: Option<String>,
    pub ruler: bool,
}

/// An empire design's ruler and species (`render.creator_rules`' design).
#[derive(Clone, Debug, Default)]
pub struct Design {
    pub ruler: DesignRuler,
    pub species_portrait: Option<String>,
    pub species_gender: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DesignRuler {
    pub portrait: Option<String>,
    pub gender: Option<String>,
    pub texture: Option<f64>,
    pub leader_class: Option<String>,
    pub phenotype: Option<f64>,
    pub clothes: Option<f64>,
    pub attachment: Option<f64>,
}

/// A rectangle on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Where a portrait icon is: its position, scale, render target type and path prefix.
#[derive(Clone, Debug, Default)]
pub struct IconAt {
    pub x: f64,
    pub y: f64,
    pub scale: Option<f64>,
    /// `character`, `character_large`, `room`, `character_without_room`
    pub kind: Option<String>,
    pub prefix: Option<String>,
}

/// An inset item of a view's layout.
#[derive(Clone, Debug, PartialEq)]
pub struct Inset {
    pub path: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The element of a `.gui` file at the end of a name path ([`Portraits::element`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub kind: String,
    pub mode: Option<&'static str>,
    pub parent: Option<String>,
    pub clip: Option<bool>,
}

/// The `character_portrait` icon of a window of a `.gui` file ([`Portraits::icon`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    pub clip: String,
    pub cut: Option<bool>,
    pub mode: Option<&'static str>,
    pub kind: String,
}

struct SpriteKind {
    kind: String,
    mode: Option<&'static str>,
}

/// The portrait database, read once: portraits, groups, selectors, the render targets.
pub struct Portraits {
    game_dir: String,
    fs: FileSystem,
    pub portraits: HashMap<String, BlockRef>,
    pub groups: HashMap<String, BlockRef>,
    /// `gfx/portraits/asset_selectors`
    pub selectors: HashMap<String, BlockRef>,
    pub character: Character,
    pub character_large: Character,
    pub room: Room,
    pub character_without_room: Room,
    sprites: Mutex<Option<Arc<HashMap<String, SpriteKind>>>>,
    elements: Mutex<HashMap<String, Option<Element>>>,
    icons: Mutex<HashMap<String, Option<Icon>>>,
}

// ---------------------------------------------------------------------------------------------

/// `field(block, key)`: the first statement's value (a token's text is unquoted by [`ftext`]).
fn field<'a>(b: Block<'a>, key: &str) -> Option<Value<'a>> {
    first_exact(b, key)
}

fn ftext(v: Option<Value<'_>>) -> Option<String> {
    text(v).map(|t| unquote(&t))
}

fn fnum(v: Option<Value<'_>>) -> Option<f64> {
    ftext(v).and_then(|t| tonumber(&t))
}

/// The bare tokens of a block, unquoted.
fn texts(v: Option<Value<'_>>) -> Vec<String> {
    match v {
        Some(Value::Block(b)) => b.tokens().map(|t| unquote(&t.to_str_lossy())).collect(),
        _ => Vec::new(),
    }
}

fn xy(v: Option<Value<'_>>) -> Option<[f64; 2]> {
    let b = v?.block()?;
    Some([fnum(field(b, "x")).unwrap_or(0.0), fnum(field(b, "y")).unwrap_or(0.0)])
}

/// A list's item at a Lua index (1-based): an integer inside the list.
fn at<T>(list: &[T], index: f64) -> Option<&T> {
    if index.fract() == 0.0 && index >= 1.0 && index <= list.len() as f64 {
        list.get(index as usize - 1)
    } else {
        None
    }
}

/// Lua's `a % b`.
fn lua_mod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

/// The distinct texture files a selector names, in its order (the creator's options: the ruler's
/// `clothes` / `attachment` index; `creator_rules.selector_options` counts the same) [I].
pub fn selector_textures(sel: Block<'_>) -> Vec<String> {
    fn add(s: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        if s.contains(".dds") {
            let s = unquote(s);
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    fn walk(t: Block<'_>, depth: u32, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        for e in t.iter() {
            match e {
                Entry::Token(t) => add(&t.to_str_lossy(), seen, out),
                Entry::Statement(s) => {
                    add(&s.key.to_str_lossy(), seen, out);
                    if depth < 5 {
                        match s.value {
                            Value::Token(v) => add(&v.to_str_lossy(), seen, out),
                            Value::Block(b) => walk(b, depth + 1, seen, out),
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    walk(sel, 0, &mut seen, &mut out);
    out
}

/// The leader's class and gender a selector's triggers are evaluated for.
struct Ctx<'a> {
    class: Option<&'a str>,
    gender: Option<&'a str>,
}

/// The triggers a selector's entry can name that are evaluated here (the leader's class and
/// gender, `always`, `AND` / `OR` / `NOT` / `NOR` of them); any other: false [I].
fn holds(t: Block<'_>, ctx: &Ctx<'_>) -> bool {
    t.statements().all(|s| holds_one(s, ctx))
}

fn holds_one(s: Statement<'_>, ctx: &Ctx<'_>) -> bool {
    // (a block as the value has no text: `unquote(nil)`, equal to a missing class or gender)
    let token_text = |v: Value<'_>| match v {
        Value::Token(t) => Some(unquote(&t.to_str_lossy())),
        Value::Block(_) => None,
    };
    match s.key.text {
        b"leader_class" => token_text(s.value).as_deref() == ctx.class,
        b"gender" => token_text(s.value).as_deref() == ctx.gender,
        b"always" => matches!(s.value, Value::Token(t) if t.text == b"yes"),
        b"AND" => holds_value(s.value, ctx),
        k @ (b"OR" | b"NOR") => {
            let any = match s.value {
                Value::Block(b) => b.statements().any(|x| holds_one(x, ctx)),
                Value::Token(_) => false,
            };
            if k == b"NOR" {
                !any
            } else {
                any
            }
        }
        b"NOT" => !holds_value(s.value, ctx),
        _ => false,
    }
}

fn holds_value(v: Value<'_>, ctx: &Ctx<'_>) -> bool {
    match v {
        Value::Block(b) => holds(b, ctx),
        // (a token has no statements)
        Value::Token(_) => true,
    }
}

impl Portraits {
    /// `portraits.db(game_dir)`: every file of `gfx/portraits/portraits` and
    /// `gfx/portraits/asset_selectors`, read (the game folder's files, in name order).
    pub fn load(game_dir: &str) -> Portraits {
        let fs = FileSystem::of(game_dir);
        let mut db = Portraits {
            game_dir: game_dir.to_string(),
            fs: fs.clone(),
            portraits: HashMap::new(),
            groups: HashMap::new(),
            selectors: HashMap::new(),
            character: Character { w: 575.0, h: 380.0, scale: 24.0, close_up: 2.0, x: 0.0, y: -20.0 },
            character_large: Character { w: 575.0, h: 500.0, scale: 12.0, close_up: 2.0, x: 0.0, y: -20.0 },
            room: Room { w: 952.0, h: 340.0, cx: 75.0, cy: 0.0, cs: 1.0 },
            character_without_room: Room { w: 952.0, h: 340.0, cx: 75.0, cy: 0.0, cs: 1.0 },
            sprites: Mutex::new(None),
            elements: Mutex::new(HashMap::new()),
            icons: Mutex::new(HashMap::new()),
        };
        for f in list_files(game_dir, "gfx/portraits/portraits", "txt") {
            let Ok(doc) = fs.parse(&f) else { continue };
            for (top, e) in doc.root().iter().enumerate() {
                let Entry::Statement(s) = e else { continue };
                let Value::Block(v) = s.value else { continue };
                match s.key.text {
                    b"portraits" | b"portrait_groups" => {
                        let into = if s.key.text == b"portraits" { &mut db.portraits } else { &mut db.groups };
                        for (sub, p) in v.iter().enumerate() {
                            if let Entry::Statement(p) = p {
                                if let Value::Block(_) = p.value {
                                    into.insert(p.key.to_str_lossy().into_owned(), BlockRef { doc: doc.clone(), top, sub: Some(sub) });
                                }
                            }
                        }
                    }
                    b"character" | b"character_large" => {
                        let c = if s.key.text == b"character" { &mut db.character } else { &mut db.character_large };
                        if let Some(size) = xy(field(v, "size")) {
                            c.w = size[0];
                            c.h = size[1];
                        }
                        if let Some(Value::Block(ent)) = field(v, "entity") {
                            c.scale = fnum(field(ent, "scale")).unwrap_or(c.scale);
                            c.close_up = fnum(field(ent, "default_close_up_scale")).unwrap_or(c.close_up);
                            if let Some(pos) = xy(field(ent, "position")) {
                                c.x = pos[0];
                                c.y = pos[1];
                            }
                        }
                    }
                    b"room" | b"character_without_room" => {
                        let r = if s.key.text == b"room" { &mut db.room } else { &mut db.character_without_room };
                        if let Some(size) = xy(field(v, "size")) {
                            r.w = size[0];
                            r.h = size[1];
                        }
                        if let Some(Value::Block(ch)) = field(v, "character") {
                            if let Some(pos) = xy(field(ch, "position")) {
                                r.cx = pos[0];
                                r.cy = pos[1];
                            }
                            r.cs = fnum(field(ch, "scale")).unwrap_or(r.cs);
                        }
                    }
                    _ => {}
                }
            }
        }
        for f in list_files(game_dir, "gfx/portraits/asset_selectors", "txt") {
            let Ok(doc) = fs.parse(&f) else { continue };
            for (top, e) in doc.root().iter().enumerate() {
                if let Entry::Statement(s) = e {
                    if let Value::Block(_) = s.value {
                        db.selectors.insert(s.key.to_str_lossy().into_owned(), BlockRef { doc: doc.clone(), top, sub: None });
                    }
                }
            }
        }
        db
    }

    pub fn game_dir(&self) -> &str {
        &self.game_dir
    }

    // -----------------------------------------------------------------------------------------
    // the asset selectors (the clothes' and the hair's textures: clothes_selector,
    // attachment_selector): `KEY = { default = "x.dds" game_setup = { ... } species = { ... } pop =
    // { ... } leader = { "x.dds" = { trigger } ... } ruler = { ... } }`

    /// A selector's texture: with an index (a design's ruler), its index-th texture; else in the
    /// scope's section the first `"x.dds" = { trigger }` that holds, the section's default, the
    /// selector's default (a section's `random` lists: their first entry [I]).
    fn selector_texture(&self, key: Option<&str>, scope: &str, ctx: &Ctx<'_>, index: Option<f64>) -> String {
        let Some(sel) = key.filter(|k| *k != "no_texture").and_then(|k| self.selectors.get(k)) else { return String::new() };
        let sel = sel.block();
        if let Some(index) = index {
            let list = selector_textures(sel);
            return at(&list, index + 1.0).or_else(|| list.first()).cloned().unwrap_or_default();
        }
        let mut default: Option<String> = None;
        if let Some(Value::Block(section)) = field(sel, scope) {
            for e in section.statements() {
                let k = e.key.to_str_lossy();
                if k == "default" && matches!(e.value, Value::Token(_)) {
                    default = default.or_else(|| ftext(Some(e.value)));
                } else if k.contains(".dds") && matches!(e.value, Value::Block(_)) && holds_value(e.value, ctx) {
                    return unquote(&k);
                } else if k == "random" {
                    if let Value::Block(r) = e.value {
                        default = default.or_else(|| texts(field(r, "list")).into_iter().next());
                    }
                }
            }
        }
        default.or_else(|| ftext(field(sel, "default"))).unwrap_or_default()
    }

    /// The portraits a group's `leader` (else `species`) section adds for the gender (its `add`
    /// blocks whose trigger names the gender, or names none) [I: the triggers are not evaluated,
    /// the gender read from them].
    fn group_list(group: Block<'_>, gender: Option<&str>) -> Vec<String> {
        let section = match field(group, "leader") {
            Some(Value::Block(b)) => Some(b),
            _ => field(group, "species").and_then(|v| v.block()),
        };
        fn scan(b: Option<Value<'_>>, genders: &mut HashSet<String>) {
            let Some(Value::Block(b)) = b else { return };
            for x in b.statements() {
                match (x.key.text, x.value) {
                    (b"gender", Value::Token(t)) => {
                        genders.insert(unquote(&t.to_str_lossy()));
                    }
                    (_, Value::Block(_)) => scan(Some(x.value), genders),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        for e in section.into_iter().flat_map(|s| s.statements()) {
            let Value::Block(v) = e.value else { continue };
            if e.key.text != b"add" && e.key.text != b"set" {
                continue;
            }
            let mut genders = HashSet::new();
            scan(field(v, "trigger"), &mut genders);
            if genders.is_empty()
                || genders.contains(gender.unwrap_or("male"))
                || (genders.contains("indeterminable") && gender.is_none())
            {
                if e.key.text == b"set" {
                    out.clear();
                }
                out.extend(texts(field(v, "portraits")));
            }
        }
        out
    }

    /// A portrait definition's parts (`tex_index`: the character texture; `clothes_index`,
    /// `hair_index`: the selectors' for the scope).
    fn portrait_of(
        &self,
        key: Option<&str>,
        tex_index: Option<f64>,
        scope: &str,
        ctx: &Ctx<'_>,
        clothes_index: Option<f64>,
        hair_index: Option<f64>,
    ) -> Option<Portrait> {
        let key = key?;
        let def = self.portraits.get(key)?.block();
        let entity = ftext(field(def, "entity"))?;
        // (the textures: plain names, or `tied_texture = { texture = "x.dds" evolution_variants }`)
        let mut tex = texts(field(def, "character_textures"));
        if let Some(Value::Block(ct)) = field(def, "character_textures") {
            for e in ct.statements() {
                if let Value::Block(v) = e.value {
                    if let Some(t) = ftext(field(v, "texture")) {
                        tex.push(t);
                    }
                }
            }
        }
        let texture = if tex.is_empty() {
            String::new()
        } else {
            let i = lua_mod(tex_index.unwrap_or(0.0), tex.len() as f64) + 1.0;
            at(&tex, i).cloned().unwrap_or_default()
        };
        Some(Portrait {
            key: key.to_string(),
            entity,
            texture,
            clothes: self.selector_texture(ftext(field(def, "clothes_selector")).as_deref(), scope, ctx, clothes_index),
            hair: self.selector_texture(ftext(field(def, "attachment_selector")).as_deref(), scope, ctx, hair_index),
        })
    }

    /// `portraits.leader(game_dir, l)`: a portrait for a leader: its portrait (a group: one of
    /// the group's leader portraits for the gender, by the leader's id [I], else its default), the
    /// character texture by the leader's id [I: the game draws it from the scope's random,
    /// `CPortraitObject::GetRandomCharacterVariationIndex`], the selectors' `leader` textures for
    /// its class (the ruler's: their `ruler` section).
    pub fn leader(&self, l: &Leader) -> Option<Portrait> {
        let key = l.portrait.as_deref().filter(|k| !k.is_empty())?;
        let id = l.id.floor();
        let mut key = Some(key.to_string());
        if let Some(group) = self.groups.get(key.as_deref().unwrap()) {
            let group = group.block();
            let list = Self::group_list(group, l.gender.as_deref());
            key = if list.is_empty() {
                ftext(field(group, "default"))
            } else {
                Some(list[lua_mod(id, list.len() as f64) as usize].clone())
            };
        }
        let ctx = Ctx { class: l.class.as_deref(), gender: l.gender.as_deref() };
        self.portrait_of(key.as_deref(), Some(id), if l.ruler { "ruler" } else { "leader" }, &ctx, None, None)
    }

    /// A group's `game_setup` portraits for the ruler's gender (`creator_rules.portrait_options`'
    /// list).
    fn setup_list(group: Block<'_>, gender: &str) -> Vec<String> {
        fn scan(t: Block<'_>, gender: &str, ok: &mut bool) {
            for e in t.statements() {
                let is_gender = matches!(e.value, Value::Token(v) if e.key.text == b"gender" && unquote(&v.to_str_lossy()) == gender);
                if is_gender {
                    *ok = true;
                } else if let Value::Block(b) = e.value {
                    scan(b, gender, ok);
                }
            }
        }
        let mut out = Vec::new();
        let Some(Value::Block(setup)) = field(group, "game_setup") else { return out };
        for add in setup.statements() {
            let Value::Block(v) = add.value else { continue };
            if add.key.text != b"add" {
                continue;
            }
            let mut ok = true;
            if let Some(Value::Block(trig)) = field(v, "trigger") {
                if let Some(Value::Block(ruler)) = field(trig, "ruler") {
                    ok = false;
                    scan(ruler, gender, &mut ok);
                }
            }
            if ok {
                out.extend(texts(field(v, "portraits")));
            }
        }
        out
    }

    /// `portraits.ruler(game_dir, design)`: the portrait of an empire design's ruler: the ruler's
    /// portrait (a group: its `game_setup` portraits for the gender, the phenotype-th), its texture,
    /// clothes and hair by the design's indices (`CPortraitObject::SetEmpireDesign`) [I: the
    /// indices over the selectors' textures in their order].
    pub fn ruler(&self, design: &Design) -> Option<Portrait> {
        let r = &design.ruler;
        let mut key = r.portrait.clone().or_else(|| design.species_portrait.clone());
        if let Some(group) = key.as_deref().and_then(|k| self.groups.get(k)) {
            let group = group.block();
            let list = Self::setup_list(group, r.gender.as_deref().unwrap_or("female"));
            key = at(&list, r.phenotype.unwrap_or(0.0) + 1.0)
                .or_else(|| list.first())
                .cloned()
                .or_else(|| ftext(field(group, "default")));
        }
        let ctx = Ctx { class: r.leader_class.as_deref(), gender: r.gender.as_deref() };
        self.portrait_of(key.as_deref(), r.texture, "game_setup", &ctx, Some(r.clothes.unwrap_or(0.0)), Some(r.attachment.unwrap_or(0.0)))
    }

    /// `portraits.species(game_dir, design, look)`: the portrait of a design's species (the
    /// preview's species panel): its portrait (a group: its `species` section's portraits for the
    /// species' gender, the first [I], else its default; a species of no gender (`not_set`) as a
    /// male one: the game's frames show Human's male portraits [I]), the selectors' `species`
    /// textures; with `look` = (clothes, attachment) (the creator's portrait grid: the design
    /// ruler's indices, as the game's frame shows [V]) those indices' textures of the selectors
    /// instead.
    pub fn species(&self, design: &Design, look: Option<(Option<f64>, Option<f64>)>) -> Option<Portrait> {
        fn scan(t: Option<Value<'_>>, neg: bool, gender: &str, excluded: &mut bool) {
            let Some(Value::Block(t)) = t else { return };
            for x in t.statements() {
                if x.key.text == b"species_gender" {
                    if neg && matches!(x.value, Value::Token(v) if unquote(&v.to_str_lossy()) == gender) {
                        *excluded = true;
                    }
                } else if let Value::Block(_) = x.value {
                    scan(Some(x.value), neg || x.key.text == b"NOT", gender, excluded);
                }
            }
        }
        let gender = match design.species_gender.as_deref() {
            Some(g @ ("female" | "male")) => g,
            _ => "male",
        };
        let mut key = design.species_portrait.clone();
        if let Some(group) = key.as_deref().and_then(|k| self.groups.get(k)) {
            let group = group.block();
            let mut list = Vec::new();
            if let Some(Value::Block(section)) = field(group, "species") {
                for e in section.statements() {
                    let Value::Block(v) = e.value else { continue };
                    if e.key.text != b"add" {
                        continue;
                    }
                    // (`NOT = { species = { species_gender = X } }`: not for the other gender)
                    let mut excluded = false;
                    scan(field(v, "trigger"), false, gender, &mut excluded);
                    if !excluded {
                        list.extend(texts(field(v, "portraits")));
                    }
                }
            }
            key = list.first().cloned().or_else(|| ftext(field(group, "default")));
        }
        let ctx = Ctx { class: None, gender: Some(gender) };
        let (clothes, hair) = look.unwrap_or((None, None));
        let p = self.portrait_of(key.as_deref(), Some(0.0), "species", &ctx, clothes, hair);
        if std::env::var_os("STELLAR_PORTRAIT_DEBUG").is_some() {
            if let Some(p) = &p {
                eprintln!(
                    "portraits: species {} -> {} clothes {} hair {}",
                    design.species_portrait.as_deref().unwrap_or("nil"),
                    key.as_deref().unwrap_or("nil"),
                    p.clothes,
                    p.hair
                );
            }
        }
        p
    }

    // -----------------------------------------------------------------------------------------

    /// The framing of a mode: the scale over the character layout's and the position offset
    /// (render target pixels, + y down): `close_up` the portrait's `custom_close_up_*`, else the
    /// defaults [I: measured on the game's frame of the creator's portrait grid,
    /// `GFX_portrait_character_close_up` at 0.36; the game's `default_close_up_scale = 2` is not
    /// applied as a plain factor; how it is, not traced]; `mid_close_up` the portrait's
    /// `custom_mid_close_up_*`, else 1.5 and { 0 220 } (the head kept in the target: by the human
    /// portraits) [I].
    fn framing(&self, p: &Portrait, mode: Option<&str>) -> (f64, [f64; 2]) {
        let Some(def) = self.portraits.get(&p.key) else { return (1.0, [0.0, 0.0]) };
        let def = def.block();
        match mode {
            Some("close_up") => {
                // (a portrait's own values as they are: the game's frame of the creator's grid shows
                // the psionic portraits' 1.8 and { 30 200 } that way [I])
                let off = xy(field(def, "custom_close_up_position_offset"));
                let scale = fnum(field(def, "custom_close_up_scale"));
                (scale.unwrap_or(1.1), off.unwrap_or([0.0, 50.0]))
            }
            Some("mid_close_up") => {
                let off = xy(field(def, "custom_mid_close_up_position_offset")).unwrap_or([0.0, 220.0]);
                (fnum(field(def, "custom_mid_close_up_scale")).unwrap_or(1.5), off)
            }
            _ => (1.0, [0.0, 0.0]),
        }
    }

    /// `portraits.inset(game_dir, p, icon, clip, mode)`: the portrait `p` in the render target the
    /// card's portrait icon shows (`icon` = the icon's place and scale), cut to `clip` (the clipping
    /// container's rectangle), in a mode (none, `close_up`, `mid_close_up`: the portrait sprite's).
    pub fn inset(&self, p: &Portrait, icon: &IconAt, clip: Option<Rect>, mode: Option<&str>) -> Option<Inset> {
        let k = icon.scale.unwrap_or(1.0);
        // the render target: a room's (room, character_without_room: the character's target placed
        // in it, `orientation = lower_left`), else the character's (character, character_large)
        let room = match icon.kind.as_deref() {
            Some("room") => Some(&self.room),
            Some("character_without_room") => Some(&self.character_without_room),
            _ => None,
        };
        let c = if icon.kind.as_deref() == Some("character_large") { &self.character_large } else { &self.character };
        let (rt_w, rt_h) = match room {
            Some(r) => (r.w, r.h),
            None => (c.w, c.h),
        };
        // the character's target's top left in the render target, and its scale there
        let (mut ox, mut oy, mut cs) = (0.0, 0.0, 1.0);
        if let Some(r) = room {
            cs = r.cs;
            ox = r.cx;
            oy = r.h - c.h * cs - r.cy;
        }
        let (mult, off) = self.framing(p, mode);
        // the entity's anchor in the character's target (centre bottom, the layout's position and
        // the framing's offset), on the screen
        let ax = icon.x + k * (ox + cs * (c.w / 2.0 + c.x + off[0]));
        // (the layout's position y: up from the bottom, -20 below it: the game's frame of the
        // empire selection's room [I])
        let ay = icon.y + k * (oy + cs * (c.h - c.y + off[1]));
        // the render target's rectangle on the screen, cut to the clip
        let clip = clip.unwrap_or(Rect { x: icon.x, y: icon.y, w: k * rt_w, h: k * rt_h });
        let (x0, y0) = (icon.x.max(clip.x), icon.y.max(clip.y));
        let (x1, y1) = ((icon.x + k * rt_w).min(clip.x + clip.w), (icon.y + k * rt_h).min(clip.y + clip.h));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let ppu = c.scale * mult * k * cs;
        let path = format!("/portrait|{}|{}|{:.4}|{:.2}|{:.2}|{}|{}", p.entity, p.texture, ppu, ax - x0, ay - y0, p.clothes, p.hair);
        Some(Inset { path: format!("{}{}", icon.prefix.as_deref().unwrap_or(""), path), x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }

    /// The portrait sprites of `interface/*.gfx` (`portraitType = { name type close_up
    /// mid_close_up masking_texture }`): name -> type and mode, read once.
    fn portrait_sprites(&self) -> Arc<HashMap<String, SpriteKind>> {
        fn scan(b: Block<'_>, out: &mut HashMap<String, SpriteKind>) {
            for e in b.statements() {
                if let Value::Block(v) = e.value {
                    if e.key.text == b"portraitType" {
                        if let Some(name) = ftext(field(v, "name")) {
                            let mode = if ftext(field(v, "mid_close_up")).as_deref() == Some("yes") {
                                Some("mid_close_up")
                            } else if ftext(field(v, "close_up")).as_deref() == Some("yes") {
                                Some("close_up")
                            } else {
                                None
                            };
                            out.insert(name, SpriteKind { kind: ftext(field(v, "type")).unwrap_or_else(|| "character".to_string()), mode });
                        }
                    } else {
                        scan(v, out);
                    }
                }
            }
        }
        let mut guard = self.sprites.lock().unwrap();
        if let Some(s) = &*guard {
            return s.clone();
        }
        let mut out = HashMap::new();
        for f in list_files(&self.game_dir, "interface", "gfx") {
            if let Ok(doc) = self.fs.parse(&f) {
                scan(doc.root(), &mut out);
            }
        }
        let out = Arc::new(out);
        *guard = Some(out.clone());
        out
    }

    /// `portraits.element(game_dir, file, window, names)`: the element at the end of the name path
    /// `names` (from `window` down: `{ "portrait_container", "portrait" }`) of a `.gui` file: its
    /// position in its parent container, its scale, its portrait sprite's type and framing, the
    /// parent's name and whether it clips (`clipping = yes`).
    pub fn element(&self, file: &str, window: &str, names: &[&str]) -> Option<Element> {
        fn find<'a>(b: Block<'a>, name: &str) -> Option<Block<'a>> {
            for e in b.statements() {
                if let Value::Block(v) = e.value {
                    if ftext(field(v, "name")).as_deref() == Some(name) {
                        return Some(v);
                    }
                    if let Some(f) = find(v, name) {
                        return Some(f);
                    }
                }
            }
            None
        }
        let key = format!("{file}|{window}|{}", names.join("/"));
        if let Some(e) = self.elements.lock().unwrap().get(&key) {
            return e.clone();
        }
        let doc = self.fs.parse(file).ok();
        let mut node = doc.as_ref().and_then(|d| find(d.root(), window));
        let mut parent = None;
        for (i, n) in names.iter().enumerate() {
            let Some(cur) = node else { break };
            if i + 1 == names.len() {
                parent = Some(cur);
            }
            node = find(cur, n);
        }
        let found = node.map(|node| {
            let pos = xy(field(node, "position")).unwrap_or([0.0, 0.0]);
            let sprite = ftext(field(node, "quadTextureSprite")).or_else(|| ftext(field(node, "spriteType"))).unwrap_or_default();
            let sprites = self.portrait_sprites();
            let sd = sprites.get(&sprite);
            Element {
                x: pos[0],
                y: pos[1],
                scale: fnum(field(node, "scale")).unwrap_or(1.0),
                kind: sd.map_or_else(|| "character".to_string(), |s| s.kind.clone()),
                mode: sd.and_then(|s| s.mode),
                parent: parent.and_then(|p| ftext(field(p, "name"))),
                clip: parent.map(|p| ftext(field(p, "clipping")).as_deref() == Some("yes")),
            }
        });
        self.elements.lock().unwrap().insert(key, found.clone());
        found
    }

    /// `portraits.icon(game_dir, file, window)`: the `character_portrait` icon of a window of a
    /// `.gui` file: its position in the container it is laid out in that is named
    /// `..._clipping_mask` (clip: that container's name; the containers between them add their
    /// positions [I: upper_left orientations]), its scale, its portrait sprite's framing (its
    /// portraitType's `close_up = yes` -> `close_up`, `mid_close_up = yes` -> `mid_close_up`,
    /// others the whole character), read once per window.
    pub fn icon(&self, file: &str, window: &str) -> Option<Icon> {
        struct Search<'s> {
            sprites: &'s HashMap<String, SpriteKind>,
            window: &'s str,
            found: Option<Icon>,
            cuts: HashMap<String, bool>,
        }
        impl Search<'_> {
            // inside: in the window; clip: the clipping container's name and (ox, oy) the offset
            // from it
            fn search(&mut self, b: Block<'_>, inside: bool, clip: Option<&str>, ox: f64, oy: f64) {
                for e in b.statements() {
                    if self.found.is_some() {
                        return;
                    }
                    let Value::Block(v) = e.value else { continue };
                    let name = ftext(field(v, "name")).unwrap_or_default();
                    let pos = xy(field(v, "position")).unwrap_or([0.0, 0.0]);
                    if let (true, Some(clip), true) = (inside, clip, e.key.text == b"iconType" && name == "character_portrait") {
                        let sprite = ftext(field(v, "quadTextureSprite")).or_else(|| ftext(field(v, "spriteType"))).unwrap_or_default();
                        let sd = self.sprites.get(&sprite);
                        self.found = Some(Icon {
                            x: ox + pos[0],
                            y: oy + pos[1],
                            scale: fnum(field(v, "scale")).unwrap_or(1.0),
                            clip: clip.to_string(),
                            cut: self.cuts.get(clip).copied(),
                            mode: sd.and_then(|s| s.mode),
                            kind: sd.map_or_else(|| "character".to_string(), |s| s.kind.clone()),
                        });
                        return;
                    }
                    if e.key.text == b"containerWindowType" {
                        if inside && name.contains("clipping_mask") {
                            self.cuts.insert(name.clone(), ftext(field(v, "clipping")).as_deref() == Some("yes"));
                            self.search(v, true, Some(&name), 0.0, 0.0);
                        } else if inside && clip.is_some() {
                            self.search(v, true, clip, ox + pos[0], oy + pos[1]);
                        } else {
                            self.search(v, inside || name == self.window, clip, ox, oy);
                        }
                    } else {
                        self.search(v, inside, clip, ox, oy);
                    }
                }
            }
        }
        let key = format!("{file}|{window}");
        if let Some(e) = self.icons.lock().unwrap().get(&key) {
            return e.clone();
        }
        let sprites = self.portrait_sprites();
        let doc = self.fs.parse(file).ok();
        let mut s = Search { sprites: &sprites, window, found: None, cuts: HashMap::new() };
        if let Some(d) = &doc {
            s.search(d.root(), false, None, 0.0, 0.0);
        }
        let found = s.found;
        self.icons.lock().unwrap().insert(key, found.clone());
        found
    }

    /// The inset of `portraits.card` and the position it goes at (1-based, as `table.insert` takes
    /// it, into `paths`: the paths of the items; those from index `n0` on are looked at): the leader's portrait inset for a card laid
    /// out from `paths[n0]` on (`rects`: its layout's rectangles by path), put above the clipping
    /// container's backgrounds (the class background, the backdrop) and under the rest of the card,
    /// as the game's portrait icon is. `None`: no inset.
    pub fn card_inset(
        &self,
        paths: &[String],
        n0: usize,
        rects: &[(String, Rect)],
        file: &str,
        window: &str,
        leader: &Leader,
    ) -> Option<(Inset, usize)> {
        let icon = self.icon(file, window)?;
        let mut clip = None;
        let mut card_rect = None;
        for (path, r) in rects {
            if path.ends_with(&format!("/{}", icon.clip)) {
                clip = Some(*r);
            } else if path.ends_with(&format!("/{window}")) {
                card_rect = Some(*r);
            }
        }
        let clip = clip?;
        let p = self.leader(leader)?;
        let at_icon = IconAt { x: clip.x + icon.x, y: clip.y + icon.y, scale: Some(icon.scale), kind: Some(icon.kind.clone()), prefix: None };
        // what cuts it: the clipping container (`clipping = yes`), within the card (a container of
        // `width = 100%` too); without clipping the render target's whole rectangle
        let c = &self.character;
        let mut cut = Rect { x: at_icon.x, y: at_icon.y, w: c.w * icon.scale, h: c.h * icon.scale };
        if icon.cut == Some(true) {
            let (mut x0, mut y0, mut x1, mut y1) = (clip.x, clip.y, clip.x + clip.w, clip.y + clip.h);
            if let Some(cr) = card_rect {
                x0 = x0.max(cr.x);
                y0 = y0.max(cr.y);
                x1 = x1.min(cr.x + cr.w);
                y1 = y1.min(cr.y + cr.h);
            }
            cut = Rect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) };
        }
        let item = self.inset(&p, &at_icon, Some(cut), icon.mode)?;
        let mut at = None;
        for (i, path) in paths.iter().enumerate().skip(n0) {
            if path.contains(&format!("/{}/", icon.clip)) {
                at = Some(i + 2);
            } else if at.is_none() && path.contains("/leader_container") {
                at = Some(i + 1);
            }
        }
        Some((item, at.unwrap_or(paths.len() + 1)))
    }
}

/// `portraits.put(game_dir, items, p, el, parent_rect, at, prefix, cut)`'s inset: the portrait at
/// the element `el` of a window laid out with its parent at `parent_rect` (cut to it when it
/// clips, and to `cut`: a scrolled list's box); `prefix`: before the inset's path (its marker
/// after it).
pub fn put(db: &Portraits, p: &Portrait, el: &Element, parent_rect: Rect, prefix: Option<&str>, cut: Option<Rect>) -> Option<Inset> {
    let icon = IconAt {
        x: parent_rect.x + el.x,
        y: parent_rect.y + el.y,
        scale: Some(el.scale),
        kind: Some(el.kind.clone()),
        prefix: prefix.map(str::to_string),
    };
    let mut clip = if el.clip == Some(true) { Some(parent_rect) } else { None };
    if let Some(cut) = cut {
        let a = clip.unwrap_or(Rect { x: icon.x, y: icon.y, w: 1e6, h: 1e6 });
        let (x0, y0) = (a.x.max(cut.x), a.y.max(cut.y));
        let (x1, y1) = ((a.x + a.w).min(cut.x + cut.w), (a.y + a.h).min(cut.y + cut.h));
        clip = Some(Rect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) });
    }
    db.inset(p, &icon, clip, el.mode)
}

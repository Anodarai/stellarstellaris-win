//! The readers' results on the 4.6.2 game files as digests: what the Lua modules gave when the
//! oracle (removed with them) found 0 differences, frozen. Needs the game folder
//! (`STELLARIS_DIR`, default `H:\SteamLibrary\steamapps\common\Stellaris`) and is skipped without
//! it; a changed game version changes the digests (re-freeze them then, see README.md).
//!
//!   cargo test --release --test golden -- --nocapture

use std::collections::BTreeSet;
use std::fmt::Debug;

use stellar_render_data::{dlc, gfx, models, particles, portraits, textureset};

fn game_dir() -> Option<String> {
    let d = std::env::var("STELLARIS_DIR").unwrap_or_else(|_| r"H:\SteamLibrary\steamapps\common\Stellaris".to_string());
    std::path::Path::new(&d).join("interface").is_dir().then(|| d.replace('\\', "/"))
}

/// FNV-1a over the text.
struct Digest(u64, usize);

impl Digest {
    fn new() -> Digest {
        Digest(0xcbf29ce484222325, 0)
    }
    fn add(&mut self, s: &str) {
        for b in s.bytes().chain(std::iter::once(b'\n')) {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100000001b3);
        }
        self.1 += 1;
    }
    fn debug(&mut self, key: &str, v: &impl Debug) {
        self.add(&format!("{key} {v:?}"));
    }
    fn show(&self) -> String {
        format!("{} items, {:016x}", self.1, self.0)
    }
}

fn expect(name: &str, got: &Digest, want: &str) {
    println!("{name}: {}", got.show());
    if want.is_empty() {
        return;
    }
    assert_eq!(got.show(), want, "{name}: the result changed (a changed game version: re-freeze)");
}

fn sorted<'a, V>(m: &'a std::collections::HashMap<String, V>) -> Vec<(&'a String, &'a V)> {
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| a.0.cmp(b.0));
    v
}

#[test]
fn gfx_digest() {
    let Some(gd) = game_dir() else { return };
    let g = gfx::Gfx::load(&gd);
    let mut d = Digest::new();
    for (k, s) in sorted(&g.sprites) {
        d.debug(k, s);
    }
    for (k, f) in sorted(&g.fonts) {
        d.debug(k, f);
    }
    for (k, c) in sorted(&g.textcolors) {
        d.debug(k, c);
    }
    d.add(&format!("files {}", g.files));
    expect("gfx", &d, GFX);
}

#[test]
fn models_digest() {
    let Some(gd) = game_dir() else { return };
    let m = models::Models::load(&gd);
    let mut d = Digest::new();
    for (k, v) in sorted(&m.main.meshes) {
        // (the animations are a map: sorted)
        let mut plain = v.clone();
        plain.animations.clear();
        d.debug(k, &plain);
        d.debug(k, &sorted(&v.animations));
    }
    for (k, v) in sorted(&m.main.entities) {
        d.debug(k, v);
    }
    for (k, v) in sorted(&m.main.anims) {
        d.debug(k, v);
    }
    d.add(&format!("files {} errors {}", m.main.files, m.main.errors));
    let mut names: Vec<&String> = m.main.entities.keys().chain(m.main.meshes.keys()).collect();
    names.sort();
    for n in names {
        d.debug(n, &m.describe(n));
    }
    expect("models", &d, MODELS);
}

#[test]
fn particles_digest() {
    let Some(gd) = game_dir() else { return };
    let p = particles::Particles::load(&gd);
    let mut d = Digest::new();
    for (k, v) in sorted(&p.effects) {
        d.debug(k, v);
    }
    for (k, v) in sorted(&p.types) {
        d.debug(k, v);
    }
    for (k, v) in sorted(&p.curves) {
        let mut inner: Vec<_> = v.iter().collect();
        inner.sort_by(|a, b| a.0.cmp(b.0));
        d.debug(k, &inner);
    }
    d.add(&format!("files {}", p.files));
    let mut names: Vec<&String> = p.effects.keys().collect();
    names.sort();
    for n in names {
        match p.describe(n) {
            Ok(x) => {
                d.debug(n, &(x.scale, x.subsystems));
                d.debug(n, &x.curves.map(sorted));
            }
            Err(e) => d.debug(n, &e),
        }
    }
    expect("particles", &d, PARTICLES);
}

#[test]
fn dlc_digest() {
    let Some(gd) = game_dir() else { return };
    let fs = stellar_script_source::FileSystem::of(&gd);
    let triggers = stellar_script_source::definitions(&fs, "common/scripted_triggers");
    let dlc = dlc::Dlc::new(&gd);
    let sets: Vec<Vec<&str>> = vec![vec![], dlc::DEFAULT.to_vec(), vec!["Megacorp"], vec!["Utopia", "Apocalypse", "Federations"], vec!["Nemesis", "Overlord"]];
    let mut d = Digest::new();
    for t in &triggers {
        let name = String::from_utf8_lossy(&t.name).to_string();
        for (i, s) in sets.iter().enumerate() {
            let set = dlc::DlcSet::new(Some(s));
            d.add(&format!("{name} {i} {}", dlc.eval_text(&set, &name)));
            d.add(&format!("{name} {i} block {}", dlc.eval(&set, t.block())));
        }
    }
    expect("dlc", &d, DLC);
}

#[test]
fn portraits_digest() {
    let Some(gd) = game_dir() else { return };
    let db = portraits::Portraits::load(&gd);
    let mut d = Digest::new();
    for (name, m) in [("portraits", &db.portraits), ("groups", &db.groups), ("selectors", &db.selectors)] {
        let mut keys: Vec<&String> = m.keys().collect();
        keys.sort();
        d.debug(name, &keys);
    }
    d.debug("character", &db.character);
    d.debug("character_large", &db.character_large);
    d.debug("room", &db.room);
    d.debug("character_without_room", &db.character_without_room);
    let mut keys: Vec<&String> = db.groups.keys().chain(db.portraits.keys()).collect();
    keys.sort();
    for key in &keys {
        for gender in [None, Some("male"), Some("female")] {
            for (id, ruler, class) in [(0.0, false, None), (1.0, false, Some("commander")), (7.0, true, Some("ruler")), (100.0, false, Some("official"))] {
                let l = portraits::Leader { id, portrait: Some(key.to_string()), gender: gender.map(String::from), class: class.map(String::from), ruler };
                d.debug(&format!("leader {key} {gender:?} {id} {ruler}"), &db.leader(&l));
            }
        }
        let design = portraits::Design { species_portrait: Some(key.to_string()), species_gender: Some("female".into()), ..Default::default() };
        d.debug(&format!("species {key}"), &db.species(&design, None));
        d.debug(&format!("species look {key}"), &db.species(&design, Some((Some(4.0), Some(1.0)))));
        let mut design = portraits::Design::default();
        design.ruler.portrait = Some(key.to_string());
        design.ruler.gender = Some("male".into());
        design.ruler.phenotype = Some(1.0);
        design.ruler.clothes = Some(2.0);
        design.ruler.attachment = Some(1.0);
        d.debug(&format!("ruler {key}"), &db.ruler(&design));
    }
    // the insets of a spread of portraits over the render targets
    let step = (keys.len() / 60).max(1);
    for key in keys.iter().step_by(step) {
        let l = portraits::Leader { id: 3.0, portrait: Some(key.to_string()), gender: Some("female".into()), class: Some("commander".into()), ruler: false };
        let Some(p) = db.leader(&l) else { continue };
        for kind in [None, Some("character"), Some("character_large"), Some("room"), Some("character_without_room")] {
            for mode in [None, Some("close_up"), Some("mid_close_up")] {
                for scale in [None, Some(0.5), Some(1.37)] {
                    let at = portraits::IconAt { x: 10.5, y: 7.25, scale, kind: kind.map(String::from), prefix: None };
                    let clip = Some(portraits::Rect { x: 20.0, y: 30.0, w: 300.0, h: 250.0 });
                    d.debug(&format!("inset {key} {kind:?} {mode:?} {scale:?}"), &db.inset(&p, &at, clip, mode));
                }
            }
        }
    }
    // the elements and icons of the .gui files naming a portrait
    for (file, window, names) in [
        ("interface/species_portrait_picker_view.gui", "species_portrait_picker_entry", &["portrait", "portrait"][..]),
        ("interface/new_game_setup.gui", "species_preview", &["portrait_window", "portrait"][..]),
        ("interface/new_game_setup.gui", "species_preview", &["species_window", "portrait", "portrait"][..]),
        ("interface/game_setup/setup.gui", "gamesetup_setupview", &["species_container", "portrait_window", "portrait"][..]),
        ("interface/select_empire_design.gui", "empire_design_entry", &["portrait_container", "portrait"][..]),
        ("interface/no_such_file.gui", "w", &["portrait"][..]),
    ] {
        d.debug(&format!("element {file} {window}"), &db.element(file, window, names));
        d.debug(&format!("icon {file} {window}"), &db.icon(file, window));
    }
    expect("portraits", &d, PORTRAITS);

    // texture_set's portraits part: the lines of every group's and portrait's textures
    let mut t = Digest::new();
    for key in &keys {
        let set: BTreeSet<String> = std::iter::once(key.to_string()).collect();
        t.debug(key, &textureset::portrait_lines(&db, &set));
    }
    expect("texture_set portraits", &t, TEXTURE_SET);
}

// the frozen digests (see the top)
const GFX: &str = "9655 items, 68f675e492154354";
const MODELS: &str = "26529 items, 081fc18b390e12f9";
const PARTICLES: &str = "7407 items, 4e7dd4fa5552bcb9";
const DLC: &str = "17990 items, 4f744629de034b1a";
const PORTRAITS: &str = "11359 items, be1de9f20b760b26";
const TEXTURE_SET: &str = "567 items, 6b7d4f0b46b0ae34";

//! The game's modifier types, made without its modifiers.log (`graph/modifier_types.lua`): the
//! types the game defines in code ([`STATIC`], `modifier_types_static.rs`) and the ones it generates
//! from its databases (resources, economic categories, jobs, districts, ship sizes, ...), each with
//! its categories, in the order the game registers them.
//!
//! The databases come parsed ([`Folder`]): a folder's definitions, `{ key, block, file, line }`, as
//! `stellar.script.source.definitions` (and `engine.defs.folder`) return them, the folder's files in
//! load order, a later definition replacing an earlier one. Categories are the labels modifiers.log
//! prints ([`crate::modifiers::CATEGORY`]).
//!
//! The rules were read off the 4.5.2 modifiers.log against the vanilla databases; every type of that
//! log is made, with its categories (`tools/modifier_types_test.lua`).

use std::collections::HashMap;

use crate::modifier_types_static as builtin;
use crate::modifiers::parse_log_line;
use crate::script::{field, field_text, words, Item, Value};

/// One definition of a database folder
#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub key: String,
    pub block: Vec<Item>,
    /// the file it is in (for the load order)
    pub file: String,
    pub line: u32,
}

/// The parsed databases: a folder's definitions (any order; each key once)
pub trait Folder {
    fn definitions(&self, folder: &str) -> &[Definition];
}

/// Folders kept in a map
#[derive(Clone, Debug, Default)]
pub struct Folders {
    pub folders: HashMap<String, Vec<Definition>>,
}

impl Folder for Folders {
    fn definitions(&self, folder: &str) -> &[Definition] {
        self.folders.get(folder).map(|v| v.as_slice()).unwrap_or(&[])
    }
}

/// The types the game defines in code, as `modifier_types_static.rs` holds them
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StaticTypes {
    /// the category lists, numbered from 1
    pub categories: Vec<Vec<String>>,
    /// (stat, category): the stats every ship size has a type of (shipsize_<size>_<stat>)
    pub ship_size_stats: Vec<(String, usize)>,
    /// (name, category): the types the game defines in code, in its order
    pub types: Vec<(String, usize)>,
}

impl StaticTypes {
    /// the built-in table (4.5.2)
    pub fn builtin() -> StaticTypes {
        StaticTypes {
            categories: builtin::CATEGORIES.iter().map(|c| c.iter().map(|s| s.to_string()).collect()).collect(),
            ship_size_stats: builtin::SHIP_SIZE_STATS.iter().map(|&(s, c)| (s.to_string(), c)).collect(),
            types: builtin::TYPES.iter().map(|&(s, c)| (s.to_string(), c)).collect(),
        }
    }

    fn category(&self, i: usize) -> Vec<String> {
        self.categories.get(i.wrapping_sub(1)).cloned().unwrap_or_default()
    }
}

/// The built-in static table's sizes (categories, ship size stats, types)
pub const STATIC: (usize, usize, usize) = (builtin::CATEGORIES.len(), builtin::SHIP_SIZE_STATS.len(), builtin::TYPES.len());

/// A generated type: its name and its category labels
pub type TypeDef = (String, Vec<String>);

// a definition's entries ------------------------------------------------------------------------

// the folder's definitions in load order (file, then line, then key)
fn ordered<'a>(folder: &'a dyn Folder, name: &str) -> Vec<&'a Definition> {
    let mut list: Vec<&Definition> = folder.definitions(name).iter().collect();
    list.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)).then(a.key.cmp(&b.key)));
    list
}

fn yes(block: &[Item], key: &str) -> bool {
    field_text(block, key) == Some("yes")
}

// the generators, in the order the game registers its types ----------------------------------

// the label of an economic category's `modifier_category` (none: Economic Units)
fn economy_category(name: &str) -> Option<&'static str> {
    Some(match name {
        "army" => "Armies",
        "colony" => "Colony",
        "country" => "Countries",
        "deposit" => "Deposits",
        "espionage" => "Espionage",
        "leader" => "Leaders",
        "megastructure" => "Megastructures",
        "planet" => "Planets",
        "pop_group" => "Pops",
        "ship" => "Ships",
        "starbase" => "Starbases",
        _ => return None,
    })
}

// the kinds of resource modifier an economic category generates, in the order the game makes them
const ECONOMY_KINDS: [&str; 4] = ["cost", "produces", "upkeep", "logistics"];

// the category a scripted modifier type gets (none: all). Vanilla uses colony, country, fleet,
// leader, pop_group and ship; the other names are those of the folder's README, their labels not
// checked against a log.
fn scripted_category(name: &str) -> Option<&'static str> {
    Some(match name {
        "all" => "All",
        "pop" => "Pops",
        "pop_group" => "Pops",
        "ship" => "Ships",
        "station" => "Space Stations",
        "fleet" => "Fleets",
        "country" => "Countries",
        "army" => "Armies",
        "leader" => "Leaders",
        "planet" => "Planets",
        "colony" => "Colony",
        "component" => "Ship Components",
        "pop_faction" => "Pop Factions",
        "deposit" => "Deposits",
        "megastructure" => "Megastructures",
        "habitability" => "Habitability",
        "starbase" => "Starbases",
        "economic_unit" => "Economic Units",
        "system" => "Star Systems",
        "federation" => "Federations",
        "espionage" => "Espionage",
        _ => return None,
    })
}

/// `^triggered_([%w_]+)_modifier$` -> the kind
fn triggered_kind(k: &str) -> Option<&str> {
    let kind = k.strip_prefix("triggered_")?.strip_suffix("_modifier")?;
    if !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        Some(kind)
    } else {
        None
    }
}

struct Emitter {
    out: Vec<TypeDef>,
    at: HashMap<String, usize>,
}

impl Emitter {
    fn emit(&mut self, name: String, categories: Vec<String>) {
        match self.at.get(&name) {
            Some(&i) => self.out[i].1 = categories,
            None => {
                self.at.insert(name.clone(), self.out.len());
                self.out.push((name, categories));
            }
        }
    }
    fn e(&mut self, name: String, labels: &[&str]) {
        self.emit(name, labels.iter().map(|s| s.to_string()).collect());
    }
}

/// The generators, in the order they run
pub const GENERATORS: [&str; 25] = [
    "static",
    "resources",
    "espionage_operation_categories",
    "economic_categories",
    "species_archetypes",
    "ethics",
    "bypass",
    "buildings",
    "zones",
    "districts",
    "planet_classes",
    "ship_sizes",
    "pop_categories",
    "pop_jobs",
    "resolution_categories",
    "anomalies",
    "situations",
    "espionage_operation_types",
    "megastructures",
    "country_types",
    "technology_categories",
    "leader_classes",
    "scripted_modifiers",
    "councilors",
    "patrons",
];

fn espionage(em: &mut Emitter, folder: &dyn Folder, name: &str) {
    for d in ordered(folder, name) {
        let c = &d.key;
        em.e(format!("{c}_speed_mult"), &["Espionage"]);
        em.e(format!("{c}_difficulty_add"), &["Espionage"]);
        em.e(format!("{c}_difficulty_mult"), &["Espionage"]);
        em.e(format!("hostile_{c}_difficulty_add"), &["Espionage"]);
        em.e(format!("hostile_{c}_difficulty_mult"), &["Espionage"]);
        em.e(format!("{c}_skill_add"), &["Espionage"]);
        em.e(format!("{c}_skill_mult"), &["Espionage"]);
    }
}

/// `generate` with another static table (what `make_modifier_types` does: the table it is making)
pub fn generate_with(folder: &dyn Folder, st: &StaticTypes) -> Vec<TypeDef> {
    let mut em = Emitter { out: Vec::new(), at: HashMap::new() };
    // the resources (common/strategic_resources), in load order
    let resources: Vec<String> =
        ordered(folder, "common/strategic_resources").iter().map(|d| d.key.clone()).collect();

    // the types the game defines in code
    for (name, c) in &st.types {
        em.emit(name.clone(), st.category(*c));
    }

    // per resource: its stockpile cap and the starbase collection types
    for r in &resources {
        em.e(format!("country_resource_max_{r}_add"), &["Countries"]);
        em.e(format!("starbase_stockpile_{r}_capacity_add"), &["Waystations"]);
        em.e(format!("starbase_stockpile_{r}_capacity_mult"), &["Waystations"]);
        em.e(format!("starbase_collected_system_{r}_add"), &["Starbases"]);
        em.e(format!("starbase_collected_system_{r}_mult"), &["Starbases", "Waystations"]);
        em.e(format!("ship_starbase_stockpile_{r}_collection_rate_add"), &["Ships"]);
        em.e(format!("ship_starbase_stockpile_{r}_collection_rate_mult"), &["Ships"]);
        em.e(format!("starbase_collected_colony_{r}_add"), &["Waystations"]);
    }

    // espionage operation categories
    espionage(&mut em, folder, "common/espionage_operation_categories");

    // economic categories: a block is read in order; a triggered modifier is made where it is
    // declared (with the modifier category declared so far), the category's own generated
    // modifiers at its end
    for d in ordered(folder, "common/economic_categories") {
        let mut label: Option<&'static str> = None;
        let mut add: Vec<String> = Vec::new();
        let mut mult: Vec<String> = Vec::new();
        let cats = |label: Option<&'static str>| [label.unwrap_or("Economic Units"), "AI Economy"];
        for e in &d.block {
            let Item::Pair { key: k, value, .. } = e else { continue };
            if k == "modifier_category" {
                if let Some(l) = value.text().and_then(economy_category) {
                    label = Some(l);
                }
            } else if k == "generate_add_modifiers" {
                add.extend(words(Some(value)).into_iter().map(String::from));
            } else if k == "generate_mult_modifiers" {
                mult.extend(words(Some(value)).into_iter().map(String::from));
            } else if let (Some(kind), Value::Block(b)) = (triggered_kind(k), value) {
                let key = field_text(b, "key");
                let types = words(field(b, "modifier_types"));
                let (t_add, t_mult) = (types.contains(&"add"), types.contains(&"mult"));
                if let Some(key) = key {
                    let c = cats(label);
                    if t_mult {
                        em.e(format!("{key}_{kind}_mult"), &c);
                    }
                    for r in &resources {
                        if t_add {
                            em.e(format!("{key}_{r}_{kind}_add"), &c);
                        }
                        if t_mult {
                            em.e(format!("{key}_{r}_{kind}_mult"), &c);
                        }
                    }
                }
            }
        }
        let c = cats(label);
        let has = |list: &Vec<String>, k: &str| list.iter().any(|w| w == k);
        for r in &resources {
            for kind in ECONOMY_KINDS {
                if has(&add, kind) {
                    em.e(format!("{}_{r}_{kind}_add", d.key), &c);
                }
                if has(&mult, kind) {
                    em.e(format!("{}_{r}_{kind}_mult", d.key), &c);
                }
            }
        }
        for kind in ECONOMY_KINDS {
            if has(&mult, kind) {
                em.e(format!("{}_{kind}_mult", d.key), &c);
            }
        }
    }

    // species archetypes that use modifiers: trait points and picks, happiness; growth for the
    // organic ones (whose happiness type is named in lower case)
    for d in ordered(folder, "common/species_archetypes") {
        if field_text(&d.block, "uses_modifiers") != Some("no") {
            let a = &d.key;
            em.e(format!("{a}_species_trait_points_add"), &["Countries"]);
            em.e(format!("{a}_species_trait_picks_add"), &["Countries"]);
            if yes(&d.block, "robotic") {
                em.e(format!("{a}_pop_happiness"), &["Pops"]);
            } else {
                em.e(format!("{}_pop_happiness", a.to_ascii_lowercase()), &["Pops"]);
                em.e(format!("{a}_logistic_growth_mult"), &["Pops"]);
                em.e(format!("{a}_bonus_pop_growth"), &["Pops"]);
                em.e(format!("{a}_bonus_pop_growth_mult"), &["Pops"]);
            }
        }
    }

    for d in ordered(folder, "common/ethics") {
        em.e(format!("pop_{}_attraction_mult", d.key), &["Pops"]);
    }

    for d in ordered(folder, "common/bypass") {
        em.e(format!("{}_empire_windup_mult", d.key), &["Countries"]);
        em.e(format!("{}_ship_windup_mult", d.key), &["Ships"]);
        em.e(format!("{}_megastructure_bypass_windup_mult", d.key), &["Megastructures"]);
    }

    for d in ordered(folder, "common/buildings") {
        em.e(format!("planet_{}_build_speed_mult", d.key), &["Colony"]);
    }

    for d in ordered(folder, "common/zones") {
        em.e(format!("planet_{}_build_speed_mult", d.key), &["Colony"]);
    }

    let districts = ordered(folder, "common/districts");
    for d in &districts {
        em.e(format!("{}_max_add", d.key), &["Colony"]);
        em.e(format!("{}_max_mult", d.key), &["Colony"]);
    }
    for d in &districts {
        em.e(format!("planet_{}_build_speed_mult", d.key), &["Colony"]);
    }

    // (random_list is a list of planet classes, not one)
    for d in ordered(folder, "common/planet_classes") {
        if d.key != "random_list" {
            em.e(format!("{}_habitability", d.key), &["Habitability"]);
            em.e(format!("{}_max_buildings_add", d.key), &["Colony"]);
            em.e(format!("{}_max_districts_add", d.key), &["Colony"]);
        }
    }

    for d in ordered(folder, "common/ship_sizes") {
        for (s, c) in &st.ship_size_stats {
            em.emit(format!("shipsize_{}_{}", d.key, s), st.category(*c));
        }
    }

    for d in ordered(folder, "common/pop_categories") {
        em.e(format!("pop_cat_{}_happiness", d.key), &["Pops"]);
        em.e(format!("pop_cat_{}_political_power", d.key), &["Pops"]);
        em.e(format!("pop_cat_{}_bonus_workforce_mult", d.key), &["Pops"]);
    }

    // jobs (the automated workforce only for one that can be automated)
    for d in ordered(folder, "common/pop_jobs") {
        let j = &d.key;
        em.e(format!("job_{j}_add"), &["Colony"]);
        em.e(format!("job_{j}_per_pop"), &["Colony"]);
        em.e(format!("job_{j}_per_crime"), &["Colony"]);
        em.e(format!("pop_{j}_workforce_mult"), &["Pops"]);
        em.e(format!("pop_{j}_bonus_workforce_mult"), &["Pops"]);
        em.e(format!("job_{j}_max_workforce_add"), &["Colony"]);
        em.e(format!("job_{j}_max_workforce_mult"), &["Colony"]);
        if field_text(&d.block, "can_be_automated") != Some("no") {
            em.e(format!("job_{j}_automated_workforce_mult"), &["Colony"]);
        }
    }

    for d in ordered(folder, "common/resolution_categories") {
        em.e(format!("{}_vote_strength_mult", d.key), &["Countries"]);
    }

    // anomaly categories
    for d in ordered(folder, "common/anomalies") {
        em.e(format!("{}_research_speed_mult", d.key), &["Leaders"]);
    }

    // a situation sized by `total_progress` (section weights) gets its two max progress types
    for d in ordered(folder, "common/situations") {
        if field(&d.block, "total_progress").is_some() {
            em.e(format!("{}_max_progress_add", d.key), &["Countries"]);
            em.e(format!("{}_max_progress_mult", d.key), &["Countries"]);
        }
    }

    espionage(&mut em, folder, "common/espionage_operation_types");

    for d in ordered(folder, "common/megastructures") {
        em.e(format!("megastructure_{}_build_speed_mult", d.key), &["Megastructures"]);
    }

    for d in ordered(folder, "common/country_types") {
        em.e(format!("damage_vs_country_type_{}_mult", d.key), &["Ships"]);
    }

    for d in ordered(folder, "common/technology/category") {
        em.e(format!("category_{}_research_speed_mult", d.key), &["Countries"]);
        em.e(format!("category_{}_draw_chance_mult", d.key), &["Countries"]);
    }

    // leader classes (the country's cap of a class only for one with a leader_capacity)
    for d in ordered(folder, "common/leader_classes") {
        let c = &d.key;
        em.e(format!("{c}_exp_gain"), &["Leaders"]);
        em.e(format!("{c}_skill_levels"), &["Leaders"]);
        em.e(format!("{c}_skill_add"), &["Leaders"]);
        em.e(format!("{c}_initial_skill"), &["Leaders"]);
        if field(&d.block, "leader_capacity").is_some() {
            em.e(format!("country_{c}_cap_add"), &["Countries"]);
        }
        em.e(format!("{c}_lifespan_add"), &["Leaders"]);
        em.e(format!("{c}_lifespan_mult"), &["Leaders"]);
    }

    // the types script defines, with the category it gives them (none: all)
    for d in ordered(folder, "common/scripted_modifiers") {
        let cat = match field(&d.block, "category") {
            None => Some("All"),
            Some(v) => v.text().and_then(scripted_category),
        };
        em.e(d.key.clone(), &[cat.unwrap_or("All")]);
    }

    for d in ordered(folder, "common/governments/councilors") {
        em.e(format!("{}_exp_gain", d.key), &["Leaders"]);
    }

    // patrons with modifiers (add_modifier = yes)
    for d in ordered(folder, "common/patrons") {
        if yes(&d.block, "add_modifier") {
            em.e(format!("add_attunement_{}", d.key), &["Countries"]);
            em.e(format!("{}_attunement_mult", d.key), &["Countries"]);
        }
    }

    em.out
}

/// The game's types in its order, each name once (a later registration of a name changes its
/// categories, not its place)
pub fn generate(folder: &dyn Folder) -> Vec<TypeDef> {
    generate_with(folder, &StaticTypes::builtin())
}

// making the static table (tools/make_modifier_types.lua) ---------------------------------------

/// What [`make_static`] made
#[derive(Clone, Debug)]
pub struct Made {
    pub table: StaticTypes,
    /// ship sizes in the databases
    pub sizes: usize,
    /// types in the log
    pub log_types: usize,
    /// runs of types no generator makes, (first, last) positions in the log from 1
    pub runs: Vec<(usize, usize)>,
}

/// The static table from a modifiers.log and the databases of the same game:
/// * CATEGORIES: the log's category lists, numbered in the order first seen;
/// * SHIP_SIZE_STATS: the stats every ship size has a type of, in the log's order for the first
///   size;
/// * TYPES: the types the game defines in code: the log's types up to the last one no generator
///   makes (the game defines them first; a few of them a database registers again later).
pub fn make_static(log: &str, folder: &dyn Folder) -> Result<Made, String> {
    // the log: names in order, their category labels
    let mut order: Vec<String> = Vec::new();
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut pos: HashMap<String, usize> = HashMap::new();
    for line in log.split('\n').filter(|l| !l.is_empty()) {
        if let Some((name, cats)) = parse_log_line(line) {
            if !pos.contains_key(name) {
                order.push(name.to_string());
                pos.insert(name.to_string(), order.len());
                labels.insert(name.to_string(), cats.to_string());
            }
        }
    }
    // the category lists, numbered in the order first seen
    let mut categories: Vec<Vec<String>> = Vec::new();
    let mut category_of: HashMap<String, usize> = HashMap::new();
    let mut category = |cats: &str, categories: &mut Vec<Vec<String>>| -> usize {
        if let Some(&i) = category_of.get(cats) {
            return i;
        }
        let list: Vec<String> = cats.split(',').filter(|c| !c.is_empty()).map(|c| c.trim().to_string()).collect();
        categories.push(list);
        category_of.insert(cats.to_string(), categories.len());
        categories.len()
    };
    for name in &order {
        category(&labels[name], &mut categories);
    }
    // the ship size stats: those every size has, in the log's order for the first size
    let sizes = {
        let mut s: Vec<&Definition> = folder.definitions("common/ship_sizes").iter().collect();
        s.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        s
    };
    if sizes.is_empty() {
        return Err("make_static: no common/ship_sizes".to_string());
    }
    let mut count: HashMap<String, std::collections::HashSet<String>> = HashMap::new();
    for s in &sizes {
        let prefix = format!("shipsize_{}_", s.key);
        for name in &order {
            if let Some(stat) = name.strip_prefix(&prefix) {
                count.entry(stat.to_string()).or_default().insert(s.key.clone());
            }
        }
    }
    let mut stats: Vec<String> = count
        .iter()
        .filter(|(_, seen)| sizes.iter().all(|s| seen.contains(&s.key)))
        .map(|(stat, _)| stat.clone())
        .collect();
    let first = format!("shipsize_{}_", sizes[0].key);
    stats.sort_by_key(|stat| pos[&format!("{first}{stat}")]);
    let mut table = StaticTypes { categories: Vec::new(), ship_size_stats: Vec::new(), types: Vec::new() };
    for stat in &stats {
        let c = category(&labels[&format!("{first}{stat}")], &mut categories);
        table.ship_size_stats.push((stat.clone(), c));
    }
    table.categories = categories.clone();
    // the types no generator makes (generated with the new table, TYPES still empty)
    let made: std::collections::HashSet<String> =
        generate_with(folder, &table).into_iter().map(|(n, _)| n).collect();
    let mut last = 0;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (i, name) in order.iter().enumerate() {
        let i = i + 1;
        if !made.contains(name) {
            last = i;
            match runs.last_mut() {
                Some(r) if r.1 == i - 1 => r.1 = i,
                _ => runs.push((i, i)),
            }
        }
    }
    for name in order.iter().take(last) {
        let c = category(&labels[name], &mut categories);
        table.types.push((name.clone(), c));
    }
    table.categories = categories;
    Ok(Made { table, sizes: sizes.len(), log_types: order.len(), runs })
}

/// The Rust source of a static table (`src/modifier_types_static.rs`)
pub fn write_static(t: &StaticTypes) -> String {
    let mut out = String::new();
    out.push_str(
        "// The game's modifier types that crate::modifier_types does not generate from the databases\n\
         // (4.5.2). Written by crate::modifier_types::write_static (the make_modifier_types example) from a\n\
         // modifiers.log; not edited by hand.\n\
         //   CATEGORIES       the category lists (labels as modifiers.log prints them), numbered from 1\n\
         //   SHIP_SIZE_STATS  (stat, category): the stats every ship size has a type of (shipsize_<size>_<stat>)\n\
         //   TYPES            (name, category): the types the game defines in code, in its order\n\
         \n\
         pub static CATEGORIES: &[&[&str]] = &[\n",
    );
    for (i, list) in t.categories.iter().enumerate() {
        let q: Vec<String> = list.iter().map(|c| format!("{:?}", c)).collect();
        out.push_str(&format!("    &[{}], // {}\n", q.join(", "), i + 1));
    }
    out.push_str("];\n\npub static SHIP_SIZE_STATS: &[(&str, usize)] = &[\n");
    for (s, c) in &t.ship_size_stats {
        out.push_str(&format!("    ({:?}, {}),\n", s, c));
    }
    out.push_str("];\n\npub static TYPES: &[(&str, usize)] = &[\n");
    for (s, c) in &t.types {
        out.push_str(&format!("    ({:?}, {}),\n", s, c));
    }
    out.push_str("];\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_file_is_written_by_write_static() {
        let text = include_str!("modifier_types_static.rs").replace("\r\n", "\n");
        assert_eq!(write_static(&StaticTypes::builtin()), text);
    }
}

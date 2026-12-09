//! The DLC triggers of the new game's screens, answered for a set of DLCs (a prescripted design's
//! `playable`, a setting's `visible`, a species class's or a shape's DLC check): `host_has_dlc` /
//! `has_dlc` and the scripted triggers built from them (`has_lithoids`, `has_megacorp`,
//! `has_not_machine_age_dlc`, `empire_design_never`, ...), with `AND` / `OR` / `NOT` / `NOR` /
//! `NAND` / `always`. Was `sim/render/lua/render/newgame_dlc.lua` (`render.newgame_dlc`).
//!
//! ```no_run
//! # use stellar_render_data::dlc::*;
//! let dlc = Dlc::new("H:/SteamLibrary/steamapps/common/Stellaris");
//! let set = DlcSet::new(None::<&[&str]>);                       // the default DLCs
//! let ok = dlc.eval_text(&set, "has_megacorp");        // a scripted trigger's name
//! ```
//!
//! The DLCs: those the game's headless reference owns (the save's `required_dlcs`; headless
//! `view.sh` loads its save's), the same list `engine.newgame` writes into a new game's save.

use std::collections::HashSet;
use std::sync::OnceLock;

use pdxscript::{Block, Value};
use stellar_script_source::{definitions, Definitions, FileSystem};

/// The default DLCs: `engine.newgame`'s (the headless reference's 14 owned ones).
pub const DEFAULT: [&str; 14] = [
    "Ancient Relics Story Pack",
    "Anniversary Portraits",
    "Apocalypse",
    "Aquatics Species Pack",
    "Distant Stars Story Pack",
    "Federations",
    "Horizon Signal",
    "Leviathans Story Pack",
    "Lithoids Species Pack",
    "Megacorp",
    "Necroids Species Pack",
    "Nemesis",
    "Overlord",
    "Plantoids Species Pack",
];

/// A set of DLC names (`dlc.set`).
#[derive(Clone, Debug, Default)]
pub struct DlcSet(HashSet<Vec<u8>>);

impl DlcSet {
    /// The set of `names`, or of [`DEFAULT`] without them.
    pub fn new<S: AsRef<str>>(names: Option<&[S]>) -> DlcSet {
        match names {
            Some(names) => DlcSet(names.iter().map(|n| n.as_ref().as_bytes().to_vec()).collect()),
            None => DlcSet(DEFAULT.iter().map(|n| n.as_bytes().to_vec()).collect()),
        }
    }

    pub fn contains(&self, name: &[u8]) -> bool {
        self.0.contains(name)
    }
}

/// The scripted triggers of a game folder (`common/scripted_triggers`, read once) and the
/// evaluator over them.
pub struct Dlc {
    fs: FileSystem,
    triggers: OnceLock<Definitions>,
}

/// The deepest chain of scripted triggers followed.
const DEPTH: u32 = 16;

impl Dlc {
    pub fn new(game_dir: &str) -> Dlc {
        Dlc { fs: FileSystem::of(game_dir), triggers: OnceLock::new() }
    }

    fn triggers(&self) -> &Definitions {
        self.triggers.get_or_init(|| definitions(&self.fs, "common/scripted_triggers"))
    }

    /// A scripted trigger's name (or `has_dlc` and the like) as a statement `name = yes`.
    pub fn eval_text(&self, set: &DlcSet, name: &str) -> bool {
        self.statement(set, name.as_bytes(), Some(b"yes"), 0)
    }

    /// A block: the AND of its statements.
    pub fn eval(&self, set: &DlcSet, block: Block<'_>) -> bool {
        self.block(set, block, 0)
    }

    /// A statement's value: a token is a statement `token = yes`, a block the AND of its
    /// statements.
    pub fn eval_value(&self, set: &DlcSet, value: Value<'_>) -> bool {
        self.value(set, value, 0)
    }

    fn value(&self, set: &DlcSet, v: Value<'_>, depth: u32) -> bool {
        match v {
            Value::Token(t) => self.statement(set, t.text, Some(b"yes"), depth),
            Value::Block(b) => self.block(set, b, depth),
        }
    }

    fn block(&self, set: &DlcSet, b: Block<'_>, depth: u32) -> bool {
        for s in b.statements() {
            if !self.statement_of(set, s.key.text, s.value, depth) {
                return false;
            }
        }
        true
    }

    fn statement_of(&self, set: &DlcSet, key: &[u8], v: Value<'_>, depth: u32) -> bool {
        match v {
            Value::Token(t) => self.statement(set, key, Some(t.text), depth),
            Value::Block(b) => self.statement_block(set, key, b, depth),
        }
    }

    /// One statement with a token value (`text`).
    fn statement(&self, set: &DlcSet, key: &[u8], text: Option<&[u8]>, depth: u32) -> bool {
        match key {
            b"host_has_dlc" | b"has_dlc" => text.is_some_and(|t| set.contains(t)),
            b"always" => text == Some(b"yes"),
            // AND = yes: the statement `yes = yes`, which no trigger defines
            b"AND" => text.is_some_and(|t| self.statement(set, t, Some(b"yes"), depth + 1)),
            // OR / NOR of a token: no statements to hold
            b"OR" => false,
            b"NOR" => true,
            b"NOT" | b"NAND" => !text.is_some_and(|t| self.statement(set, t, Some(b"yes"), depth + 1)),
            _ => self.scripted(key, text, depth, set),
        }
    }

    /// One statement with a block value.
    fn statement_block(&self, set: &DlcSet, key: &[u8], b: Block<'_>, depth: u32) -> bool {
        match key {
            // (a block as the `text` of the Lua: no DLC, not "yes")
            b"host_has_dlc" | b"has_dlc" | b"always" => false,
            b"AND" => self.block(set, b, depth + 1),
            b"OR" | b"NOR" => {
                let any = b
                    .statements()
                    .any(|e| self.statement_of(set, e.key.text, e.value, depth + 1));
                if key == b"OR" {
                    any
                } else {
                    !any
                }
            }
            b"NOT" | b"NAND" => !self.block(set, b, depth + 1),
            _ => self.scripted(key, None, depth, set),
        }
    }

    /// A scripted trigger, `name = yes` or `name = no`; any other statement holds only for
    /// `optimize_memory` (no condition).
    fn scripted(&self, key: &[u8], text: Option<&[u8]>, depth: u32, set: &DlcSet) -> bool {
        if depth < DEPTH {
            if let Some(t) = self.triggers().get(key) {
                let r = self.block(set, t.block(), depth + 1);
                return if text == Some(b"no") { !r } else { r };
            }
        }
        key == b"optimize_memory"
    }
}

//! Parsed Paradox script, as the modifier types and the economic categories read it.
//!
//! The crate takes the game's databases already parsed: a block is a list of [`Item`]s, the shape
//! of a `pdxscript` tree (an entry `key op value`, or a bare word in a list block). The parser
//! (`crates/pdxscript`) fills these when it is wired in; nothing here parses text.

/// One entry of a block
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// `key op value` (op: "=", "<", ">=", "?=", ...)
    Pair { key: String, op: String, value: Value },
    /// a bare word or quoted string in a list block (`{ produces upkeep }`), unquoted
    Word(String),
    /// a block without a key (`{ { ... } }`)
    Block(Vec<Item>),
}

/// The value of an entry
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// a word, number or quoted string (unquoted)
    Text(String),
    Block(Vec<Item>),
}

impl Value {
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(t) => Some(t),
            Value::Block(_) => None,
        }
    }
    pub fn block(&self) -> Option<&[Item]> {
        match self {
            Value::Block(b) => Some(b),
            Value::Text(_) => None,
        }
    }
}

impl Item {
    /// the key of a pair
    pub fn key(&self) -> Option<&str> {
        match self {
            Item::Pair { key, .. } => Some(key),
            _ => None,
        }
    }
}

/// The value of the first `key op value` of a block
pub fn field<'a>(block: &'a [Item], key: &str) -> Option<&'a Value> {
    block.iter().find_map(|e| match e {
        Item::Pair { key: k, value, .. } if k == key => Some(value),
        _ => None,
    })
}

/// The text of the first `key = value` of a block (None: absent or a block)
pub fn field_text<'a>(block: &'a [Item], key: &str) -> Option<&'a str> {
    field(block, key).and_then(|v| v.text())
}

/// The bare words of a list block, in order (a text value has none)
pub fn words(v: Option<&Value>) -> Vec<&str> {
    match v {
        Some(Value::Block(b)) => b
            .iter()
            .filter_map(|e| match e {
                Item::Word(w) => Some(w.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

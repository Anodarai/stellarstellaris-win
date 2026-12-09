//! `engine.world`'s functions over the store, as `engine.store.world` has them (the readers and
//! the writers in the save's own form). Each says which Lua function it is; the differences are
//! of types only: a block is a [`Block`], a value read a [`Value`], a token written a [`Token`],
//! and an entry handed to a writer an [`Ent`] (what an entry view's `_p` finds in Lua).

use super::raw::{BLOCK, NUMBER, TEXT};
use super::{Block, Ent, Inserted, Result, Str, Token, Value, World};

impl World {
    /// `world.field(obj, key)`: the first `key`'s value.
    pub fn field(&self, obj: Block, key: &str) -> Option<Value> {
        let i = self.find(obj, self.kid(key)?)?;
        self.value(i)
    }

    /// `world.field` of a value that may not be a block (Lua code chaining fields: `field(field(o,
    /// a), b)`): None unless it is one.
    pub fn field_of(&self, obj: Option<Value>, key: &str) -> Option<Value> {
        self.field(obj?.block()?, key)
    }

    /// `world.path(obj, k1, k2, ...)`: fields followed through blocks.
    pub fn path(&self, obj: Block, keys: &[&str]) -> Option<Value> {
        let mut v = Value::Block(obj);
        for k in keys {
            v = self.field(v.block()?, k)?;
        }
        Some(v)
    }

    /// `world.fields(obj, key)`: the entries of every `key`, in order (their values: [`World::text`]
    /// for a token, as `world.fields` gives the text, or [`World::block_of`]).
    pub fn fields(&self, obj: Block, key: &str) -> Vec<Ent> {
        let mut out = Vec::new();
        let Some(k) = self.kid(key) else { return out };
        let mut i = self.find(obj, k);
        while let Some(j) = i {
            out.push(j);
            i = self.find_next(obj, k, j);
        }
        out
    }

    /// `world.list(block)`: the bare tokens of a list block, as text.
    pub fn list(&self, b: Block) -> Vec<String> {
        self.entries(b)
            .filter(|&i| {
                let e = self.entry(i);
                e.op == 0 && (e.kind == TEXT || e.kind == NUMBER)
            })
            .filter_map(|i| self.text(i).map(|t| t.into_owned()))
            .collect()
    }

    /// `world.blocks(block)`: the bare blocks of a list block.
    pub fn blocks(&self, b: Block) -> Vec<Block> {
        self.entries(b)
            .filter_map(|i| {
                let e = self.entry(i);
                (e.op == 0 && e.kind == BLOCK).then_some(Block(e.a))
            })
            .collect()
    }

    /// `world.statements(h)`: the block's `key = value` statements (the key and the entry).
    pub fn statements(&self, b: Block) -> Vec<(Str, Ent)> {
        self.entries(b).filter_map(|i| self.key_of(i).map(|k| (k, i))).collect()
    }

    /// `world.find_entry(obj, key)`: the first `key`'s entry.
    pub fn find_entry(&self, obj: Block, key: &str) -> Option<Ent> {
        self.find(obj, self.kid(key)?)
    }

    /// `world.child(obj, key)`: the block under `key`, made (`key = { }` at the end) if there is none.
    pub fn child(&self, obj: Block, key: &str) -> Result<Block> {
        if let Some(Value::Block(b)) = self.field(obj, key) {
            return Ok(b);
        }
        Ok(self.append_block(obj, Some(key), None)?.0)
    }

    /// `world.append(obj, key, block)`: `key = <block>` at the end; the block.
    pub fn append_child(&self, obj: Block, key: &str, child: Block) -> Result<Block> {
        Ok(self.append_block(obj, Some(key), Some(child))?.0)
    }

    /// `world.insert(obj, pos, key, value[, quoted])` with a token.
    pub fn insert(&self, obj: Block, pos: u32, key: &str, value: Token<'_>, quoted: bool) -> Result<Ent> {
        Ok(self.insert_at(obj, pos, Some(key), Inserted::Token(value), quoted)?)
    }

    /// `world.insert(obj, pos, key, block)`.
    pub fn insert_child(&self, obj: Block, pos: u32, key: &str, child: Block) -> Result<Block> {
        self.insert_at(obj, pos, Some(key), Inserted::Block(child), false)?;
        Ok(child)
    }

    /// `world.append_value(block, v[, quoted])`: a bare value at the end; Lua passes `tostring(v)`,
    /// so give the text ([`super::lua_tostring`] for a number).
    pub fn push_text(&self, b: Block, text: &str, quoted: bool) -> Result<Ent> {
        Ok(self.append_value(b, Token::Text(text), quoted)?)
    }

    /// `world.push(block, child)` with a block: a bare block at the end.
    pub fn push_block(&self, b: Block, child: Block) -> Result<Block> {
        Ok(self.append_block(b, None, Some(child))?.0)
    }

    /// `world.remove_value(block, v)`: every bare token whose text is `v` taken out.
    pub fn remove_value(&self, b: Block, text: &str) {
        let rec = self.block_rec(b);
        for i in (rec.first..rec.first + rec.count).rev() {
            let e = self.entry(Ent(i));
            if e.op == 0 && (e.kind == TEXT || e.kind == NUMBER) && self.text(Ent(i)).as_deref() == Some(text) {
                self.remove_at(b, Ent(i));
            }
        }
    }

    /// `world.remove_entry(block, e)` with an entry (an index, or a view's position).
    pub fn remove_entry(&self, b: Block, i: Ent) -> bool {
        self.remove_at(b, i)
    }

    /// `world.remove_entry(block, child)` with a bare block's handle: the first entry holding it.
    pub fn remove_block_entry(&self, b: Block, child: Block) -> bool {
        match self.entries(b).find(|&i| {
            let e = self.entry(i);
            e.kind == BLOCK && e.a == child.0
        }) {
            Some(i) => self.remove_at(b, i),
            None => false,
        }
    }

    /// `world.set_entry(block, e, text)` with a token: the entry's token set to `text` (Lua passes
    /// `tostring(t)`: a number given there becomes its text, [`super::lua_tostring`]).
    pub fn set_entry_text(&self, i: Ent, text: &str) -> Result<()> {
        Ok(self.set_value(i, Token::Text(text), None)?)
    }

    /// `world.set_text(block, pos, text)`: the token at position pos (1-based) set.
    pub fn set_text(&self, b: Block, pos: u32, text: &str) -> Result<()> {
        let first = self.block_rec(b).first;
        Ok(self.set_value(Ent(first + pos - 1), Token::Text(text), None)?)
    }

    /// `world.set_key(block, pos, key)`: the key of the entry at position pos.
    pub fn set_key(&self, b: Block, pos: u32, key: &str) -> Result<()> {
        let first = self.block_rec(b).first;
        Ok(self.set_key_at(b, Ent(first + pos - 1), key)?)
    }

    /// `world.insert_value(block, pos, v)` with a token's text.
    pub fn insert_value(&self, b: Block, pos: u32, text: &str, quoted: bool) -> Result<Ent> {
        Ok(self.insert_at(b, pos, None, Inserted::Token(Token::Text(text)), quoted)?)
    }

    /// `world.remove_at(block, pos)`: the entry at position pos (1-based) taken out.
    pub fn remove_pos(&self, b: Block, pos: u32) -> bool {
        let first = self.block_rec(b).first;
        pos >= 1 && self.remove_at(b, Ent(first + pos - 1))
    }

    /// `world.none_slot(store, index, gen)`: the id of the first `<id> = none` slot whose id is
    /// index modulo gen (16777216 by default).
    pub fn none_slot(&self, kind: &str, index: u32, gen: Option<u32>) -> Option<u32> {
        let holder = self.holder(kind)?;
        let none = self.kid("none")?;
        let gen = gen.unwrap_or(16777216);
        self.entries(holder).find_map(|i| {
            let e = self.entry(i);
            if e.op != 0 && e.kind == TEXT && e.a == none.0 {
                let id: u32 = self.str(Str(e.key)).parse().ok()?;
                (id % gen == index).then_some(id)
            } else {
                None
            }
        })
    }

    /// `world.next_index(kind)`: one more than the largest id's index (modulo 16777216).
    pub fn next_index(&self, kind: &str) -> u32 {
        self.all(kind).iter().map(|id| id % 16777216).max().map_or(0, |m| m + 1)
    }

    /// The world as the save's text (`world.write()`: `S.write` of the root).
    pub fn write_world(&self) -> Option<String> {
        Some(self.write(self.root()?))
    }
}

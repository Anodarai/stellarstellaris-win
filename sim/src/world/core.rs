//! The store's operations: `sim/lua/engine/store/core.lua` in Rust, write for write.
//!
//! Every operation here does what its Lua twin does to the records: the same entries moved, the
//! same allocation from the main state's chunks (so the same block and entry ids for the same
//! sequence of writes), the same key index upkeep. That is what lets a Rust port and the Lua it
//! replaces leave the store byte-identical, and lets the two languages write the same blocks in
//! turn. See docs/data_layer.md sections 2 to 4 for the layout and the index.

use std::borrow::Cow;

use super::raw::{BlockRec, Entry, Full, BLOCK, COND, NEGATED, NUMBER, TEXT, VALUE_QUOTED};
use super::text::{lua_tonumber, number_text};
use super::{Block, Ent, Str, Token, Value, World};

const CHUNK_E: u32 = 65536;
const CHUNK_B: u32 = 16384;
const CHUNK_I: u32 = 16384;
const OP_TEXT: [&str; 9] = ["", "=", "==", "!=", "<", ">", "<=", ">=", "?="];

/// An operator's text (`=`, `<=`, ...) to its code, as `core.lua`'s OPS.
pub fn op_code(op: &str) -> Option<u8> {
    OP_TEXT.iter().position(|o| *o == op).filter(|&i| i > 0).map(|i| i as u8)
}

/// An operator's code to its text.
pub fn op_text(op: u8) -> &'static str {
    OP_TEXT.get(op as usize).copied().unwrap_or("")
}

#[inline]
fn slot1(k: u32, mask: u32) -> u32 {
    k & mask
}
#[inline]
fn slot2(k: u32, mask: u32) -> u32 {
    // bit.rshift(bit.tobit(k * 40503), 5): the product's low 32 bits, shifted logically
    (k.wrapping_mul(40503) >> 5) & mask
}

impl World {
    // --- strings ---------------------------------------------------------------------------------

    /// The bytes of a string.
    pub fn bytes(&self, s: Str) -> &[u8] {
        self.raw.str_bytes(s.0)
    }

    /// A string's text (the save's texts are UTF-8; anything else is shown lossily).
    pub fn str(&self, s: Str) -> Cow<'_, str> {
        String::from_utf8_lossy(self.raw.str_bytes(s.0))
    }

    /// `S.id`: the id of a text, interned if new.
    pub fn id(&self, text: &str) -> Result<Str, Full> {
        if let Some(&id) = self.sids.borrow().get(text) {
            return Ok(Str(id));
        }
        let id = self.raw.intern(text.as_bytes())?;
        self.sids.borrow_mut().insert(text.to_string(), id);
        Ok(Str(id))
    }

    /// `S.kid`: the id of a key, or None when no such string was ever interned (nothing has it).
    pub fn kid(&self, text: &str) -> Option<Str> {
        if let Some(&id) = self.sids.borrow().get(text) {
            return Some(Str(id));
        }
        let id = self.raw.lookup(text.as_bytes())?;
        self.sids.borrow_mut().insert(text.to_string(), id);
        Some(Str(id))
    }

    /// `S.num_of`: the number a string reads as (Lua's `tonumber`), cached per string.
    pub fn num_of(&self, s: Str) -> Option<f64> {
        let i = s.0 as usize;
        {
            let c = self.nums.borrow();
            if let Some(&v) = c.get(i) {
                if v.to_bits() != NUM_UNKNOWN {
                    return if v.to_bits() == NUM_NONE { None } else { Some(v) };
                }
            }
        }
        let v = lua_tonumber(self.raw.str_bytes(s.0));
        let mut c = self.nums.borrow_mut();
        if c.len() <= i {
            c.resize(i + 1, f64::from_bits(NUM_UNKNOWN));
        }
        c[i] = v.unwrap_or(f64::from_bits(NUM_NONE));
        v
    }

    // --- allocation (from the main state's chunks) ------------------------------------------------

    fn alloc_entries(&self, n: u32) -> Result<u32, Full> {
        if n == 0 {
            return Ok(0);
        }
        if n > 4096 {
            return self.raw.reserve(0, n);
        }
        let mut a = self.raw.alloc();
        if a.e_lo + n > a.e_hi {
            a.e_lo = self.raw.reserve(0, CHUNK_E)?;
            a.e_hi = a.e_lo + CHUNK_E;
        }
        let f = a.e_lo;
        a.e_lo = f + n;
        self.raw.set_alloc(a);
        Ok(f)
    }

    fn alloc_block(&self) -> Result<u32, Full> {
        let mut a = self.raw.alloc();
        if a.b_lo >= a.b_hi {
            a.b_lo = self.raw.reserve(1, CHUNK_B)?;
            a.b_hi = a.b_lo + CHUNK_B;
        }
        let f = a.b_lo;
        a.b_lo = f + 1;
        self.raw.set_alloc(a);
        Ok(f)
    }

    fn alloc_index(&self, n: u32) -> Result<u32, Full> {
        if n > 4096 {
            return self.raw.reserve(2, n);
        }
        let mut a = self.raw.alloc();
        if a.i_lo + n > a.i_hi {
            a.i_lo = self.raw.reserve(2, CHUNK_I)?;
            a.i_hi = a.i_lo + CHUNK_I;
        }
        let f = a.i_lo;
        a.i_lo = f + n;
        self.raw.set_alloc(a);
        Ok(f)
    }

    /// `S.new_block(cap)`: a new empty block.
    pub fn new_block(&self, cap: u32) -> Result<Block, Full> {
        let bid = self.alloc_block()?;
        let first = self.alloc_entries(cap)?;
        self.raw.set_block(bid, BlockRec { first, count: 0, cap, index: 0 });
        Ok(Block(bid))
    }

    // --- the key index ----------------------------------------------------------------------------

    fn empty_ix(&self) -> Result<u32, Full> {
        let mut e = self.raw.counter(super::raw::SLOT_EMPTY_IX) as u32;
        if e == 0 {
            e = self.alloc_index(3)?;
            self.raw.set_ix(e, 0);
            self.raw.set_ix(e + 1, 0);
            self.raw.set_ix(e + 2, 0);
            self.raw.set_counter(super::raw::SLOT_EMPTY_IX, e as u64);
        }
        Ok(e)
    }

    /// `index_add`: key at pos into index ix, unless it is there (the first entry stays); false
    /// when it does not fit.
    fn index_add(&self, ix: u32, key: u32, pos: u32) -> bool {
        let r = &self.raw;
        let mask = r.ix(ix);
        if r.ix(ix + 1 + 2 * slot1(key, mask)) == key || r.ix(ix + 1 + 2 * slot2(key, mask)) == key {
            return true;
        }
        let (mut key, mut pos) = (key, pos);
        let mut h = slot1(key, mask);
        for _ in 0..64 {
            let s = ix + 1 + 2 * h;
            let (ok, op) = (r.ix(s), r.ix(s + 1));
            r.set_ix(s, key);
            r.set_ix(s + 1, pos);
            if ok == 0 {
                return true;
            }
            key = ok;
            pos = op;
            let a = slot1(key, mask);
            h = if h == a { slot2(key, mask) } else { a };
        }
        false
    }

    /// `drop_index`: the block's index dropped (its entries moved); kept to be built again in the
    /// same slots.
    pub fn drop_index(&self, b: Block) {
        let mut rec = self.raw.block(b.0);
        let ix = rec.index;
        if ix != 0 && self.raw.ix(ix) != 0 {
            self.stale.borrow_mut().insert(b.0, ix);
        }
        rec.index = 0;
        self.raw.set_block(b.0, rec);
    }

    fn fill_index(&self, b: Block, ix: u32) -> bool {
        let rec = self.raw.block(b.0);
        for p in 0..rec.count {
            let e = self.raw.entry(rec.first + p);
            if e.op != 0 && e.key != 0 && !self.index_add(ix, e.key, p) {
                return false;
            }
        }
        true
    }

    fn count_keys(&self, b: Block) -> u32 {
        let rec = self.raw.block(b.0);
        (0..rec.count).filter(|p| self.raw.entry(rec.first + p).op != 0).count() as u32
    }

    /// `build_index`: the block's key index built (in the slots it had, when its keys fit).
    pub fn build_index(&self, b: Block) -> Result<u32, Full> {
        let old = self.stale.borrow_mut().remove(&b.0);
        if let Some(old) = old {
            return self.rebuild_index(b, old);
        }
        let keys = self.count_keys(b);
        if keys == 0 {
            let e = self.empty_ix()?;
            let mut rec = self.raw.block(b.0);
            rec.index = e;
            self.raw.set_block(b.0, rec);
            return Ok(e);
        }
        let mut size = 4u32;
        while size < 4 * keys {
            size *= 2;
        }
        loop {
            let ix = self.alloc_index(1 + 2 * size)?;
            self.raw.set_ix(ix, size - 1);
            for s in ix + 1..=ix + 2 * size {
                self.raw.set_ix(s, 0);
            }
            if self.fill_index(b, ix) {
                let mut rec = self.raw.block(b.0);
                rec.index = ix;
                self.raw.set_block(b.0, rec);
                return Ok(ix);
            }
            size *= 2;
        }
    }

    /// `S.rebuild_index(bid, ix)`: the index built again in ix when the keys fit, else anew.
    pub fn rebuild_index(&self, b: Block, ix: u32) -> Result<u32, Full> {
        if ix != 0 && self.raw.ix(ix) != 0 {
            let size = self.raw.ix(ix) + 1;
            let keys = self.count_keys(b);
            if keys > 0 && 4 * keys <= size {
                for s in ix + 1..=ix + 2 * size {
                    self.raw.set_ix(s, 0);
                }
                if self.fill_index(b, ix) {
                    let mut rec = self.raw.block(b.0);
                    rec.index = ix;
                    self.raw.set_block(b.0, rec);
                    return Ok(ix);
                }
            }
        }
        self.build_index(b)
    }

    /// `S.find`: the first entry of key k in the block, or None (the index built first when the
    /// block has none: the main thread's rule).
    pub fn find(&self, b: Block, k: Str) -> Option<Ent> {
        let rec = self.raw.block(b.0);
        let ix = if rec.index != 0 {
            rec.index
        } else if !self.serial.get() {
            return self.scan(b, k);
        } else {
            match self.build_index(b) {
                Ok(ix) => ix,
                // (no room for an index: a scan, as a worker does)
                Err(_) => return self.scan(b, k),
            }
        };
        let first = self.raw.block(b.0).first;
        let mask = self.raw.ix(ix);
        let s = ix + 1 + 2 * slot1(k.0, mask);
        if self.raw.ix(s) == k.0 {
            return Some(Ent(first + self.raw.ix(s + 1)));
        }
        let s = ix + 1 + 2 * slot2(k.0, mask);
        if self.raw.ix(s) == k.0 {
            return Some(Ent(first + self.raw.ix(s + 1)));
        }
        None
    }

    fn scan(&self, b: Block, k: Str) -> Option<Ent> {
        let rec = self.raw.block(b.0);
        (rec.first..rec.first + rec.count).find(|&i| {
            let e = self.raw.entry(i);
            e.key == k.0 && e.op != 0
        }).map(Ent)
    }

    /// `S.find_next`: the next entry of key k after entry i in the block.
    pub fn find_next(&self, b: Block, k: Str, i: Ent) -> Option<Ent> {
        let rec = self.raw.block(b.0);
        let last = rec.first + rec.count;
        (i.0 + 1..last).find(|&j| self.raw.entry(j).key == k.0).map(Ent)
    }

    // --- reads ------------------------------------------------------------------------------------

    /// The record of entry i.
    #[inline]
    pub fn entry(&self, i: Ent) -> Entry {
        self.raw.entry(i.0)
    }

    /// The record of a block.
    #[inline]
    pub fn block_rec(&self, b: Block) -> BlockRec {
        self.raw.block(b.0)
    }

    /// The block's entries, in order (a snapshot of the range: writing the block while walking it
    /// leaves the range stale, as in Lua).
    pub fn entries(&self, b: Block) -> std::iter::Map<std::ops::Range<u32>, fn(u32) -> Ent> {
        let rec = self.raw.block(b.0);
        (rec.first..rec.first + rec.count).map(Ent as fn(u32) -> Ent)
    }

    /// `S.count`
    pub fn count(&self, b: Block) -> u32 {
        self.raw.block(b.0).count
    }

    /// The position (1-based) of entry i in block b.
    pub fn position(&self, b: Block, i: Ent) -> u32 {
        i.0 - self.raw.block(b.0).first + 1
    }

    /// The entry at position `pos` (1-based) of block b, or None past its end.
    pub fn at(&self, b: Block, pos: u32) -> Option<Ent> {
        let rec = self.raw.block(b.0);
        (pos >= 1 && pos <= rec.count).then(|| Ent(rec.first + pos - 1))
    }

    /// `S.token`: a token's value as `world.field` gives it (a number when its text reads as one),
    /// None for a block or a condition.
    pub fn token(&self, i: Ent) -> Option<Value> {
        let e = self.raw.entry(i.0);
        match e.kind {
            NUMBER => Some(Value::Num(e.num())),
            TEXT => Some(match self.num_of(Str(e.a)) {
                Some(n) => Value::Num(n),
                None => Value::Text(Str(e.a)),
            }),
            _ => None,
        }
    }

    /// `world.field`'s value of an entry: a token's, or a block.
    pub fn value(&self, i: Ent) -> Option<Value> {
        let e = self.raw.entry(i.0);
        if e.kind == BLOCK {
            return Some(Value::Block(Block(e.a)));
        }
        self.token(i)
    }

    /// `S.text`: a token's text as the save writes it (a number entry as `number_text`).
    pub fn text(&self, i: Ent) -> Option<Cow<'_, str>> {
        let e = self.raw.entry(i.0);
        match e.kind {
            NUMBER => Some(Cow::Owned(number_text(e.num()))),
            TEXT => Some(self.str(Str(e.a))),
            _ => None,
        }
    }

    /// Lua's `tonumber(S.text(i))`: what code reading `e.value.text` and `tonumber` gets.
    pub fn text_number(&self, i: Ent) -> Option<f64> {
        let e = self.raw.entry(i.0);
        match e.kind {
            // (number_text's text read back: the 5 decimals it keeps)
            NUMBER => lua_tonumber(number_text(e.num()).as_bytes()),
            TEXT => self.num_of(Str(e.a)),
            _ => None,
        }
    }

    /// The block an entry holds (`S.block_of`).
    pub fn block_of(&self, i: Ent) -> Option<Block> {
        let e = self.raw.entry(i.0);
        (e.kind == BLOCK).then_some(Block(e.a))
    }

    /// The key of an entry (None for a bare value).
    pub fn key_of(&self, i: Ent) -> Option<Str> {
        let e = self.raw.entry(i.0);
        (e.op != 0).then_some(Str(e.key))
    }

    /// Whether entry i is `key op ...` with this key's text.
    pub fn key_is(&self, i: Ent, key: Str) -> bool {
        let e = self.raw.entry(i.0);
        e.op != 0 && e.key == key.0
    }

    /// `S.val`
    pub fn val(&self, b: Block, key: &str) -> Option<Value> {
        let i = self.find(b, self.kid(key)?)?;
        self.token(i)
    }

    /// `S.blk`
    pub fn blk(&self, b: Block, key: &str) -> Option<Block> {
        let i = self.find(b, self.kid(key)?)?;
        self.block_of(i)
    }

    /// `S.num`
    pub fn num(&self, b: Block, key: &str) -> Option<f64> {
        let i = self.find(b, self.kid(key)?)?;
        let e = self.raw.entry(i.0);
        match e.kind {
            NUMBER => Some(e.num()),
            TEXT => self.num_of(Str(e.a)),
            _ => None,
        }
    }

    /// `S.txt`
    pub fn txt(&self, b: Block, key: &str) -> Option<Cow<'_, str>> {
        let i = self.find(b, self.kid(key)?)?;
        self.text(i)
    }

    /// `S.numbers`: the bare numbers of a list block.
    pub fn numbers(&self, b: Block) -> Vec<f64> {
        self.entries(b)
            .filter_map(|i| {
                let e = self.raw.entry(i.0);
                if e.op != 0 {
                    return None;
                }
                match e.kind {
                    TEXT => self.num_of(Str(e.a)),
                    NUMBER => Some(e.num()),
                    _ => None,
                }
            })
            .collect()
    }

    // --- writes -----------------------------------------------------------------------------------

    /// `grow`: room for `need` more entries at the end (the block moves to a range twice as large).
    fn grow(&self, b: Block, need: u32) -> Result<(), Full> {
        let rec = self.raw.block(b.0);
        let n = rec.count;
        if n + need <= rec.cap {
            return Ok(());
        }
        let mut cap = rec.cap * 2;
        if cap < 4 {
            cap = 4;
        }
        while cap < n + need {
            cap *= 2;
        }
        let first = self.alloc_entries(cap)?;
        self.raw.copy_entries(first, rec.first, n);
        let mut rec = self.raw.block(b.0);
        rec.first = first;
        rec.cap = cap;
        self.raw.set_block(b.0, rec);
        Ok(())
    }

    /// `push`: a new entry at the end (its key and operator; its value is the caller's).
    fn push(&self, b: Block, key: u32, op: u8) -> Result<Ent, Full> {
        self.grow(b, 1)?;
        let mut rec = self.raw.block(b.0);
        let i = rec.first + rec.count;
        let mut e = self.raw.entry(i);
        e.key = key;
        e.op = op;
        e.flags = 0;
        e.pad = 0;
        self.raw.set_entry(i, e);
        rec.count += 1;
        let ix = rec.index;
        if ix != 0 && op != 0 {
            let mask = self.raw.ix(ix);
            // (the shared empty index has mask 0; a full one is built again when next needed)
            if mask == 0 || 2 * rec.count > mask + 1 || !self.index_add(ix, key, rec.count - 1) {
                rec.index = 0;
            }
        }
        self.raw.set_block(b.0, rec);
        Ok(Ent(i))
    }

    /// `set_value`: entry i's token set; `quoted` None keeps the value's quote flag.
    pub fn set_value(&self, i: Ent, value: Token<'_>, quoted: Option<bool>) -> Result<(), Full> {
        let mut e = self.raw.entry(i.0);
        match value {
            Token::Num(v) => {
                if v == v.floor() && v > -9007199254740992.0 && v < 9007199254740992.0 {
                    e.kind = NUMBER;
                    e.set_num(v);
                } else {
                    let t = number_text(v);
                    if t.ends_with('.') {
                        e.kind = TEXT;
                        e.a = self.id(&t)?.0;
                        e.b = 0;
                    } else {
                        e.kind = NUMBER;
                        e.set_num(lua_tonumber(t.as_bytes()).unwrap_or(f64::NAN));
                    }
                }
            }
            Token::Text(t) => {
                e.kind = TEXT;
                e.a = self.id(t)?.0;
                e.b = 0;
            }
        }
        if let Some(q) = quoted {
            e.flags = if q { (e.flags & 1) | VALUE_QUOTED } else { e.flags & 1 };
        }
        self.raw.set_entry(i.0, e);
        Ok(())
    }

    /// `S.set`: the first `key = <token>` changed, or appended.
    pub fn set(&self, b: Block, key: &str, value: Token<'_>) -> Result<Ent, Full> {
        let k = self.id(key)?;
        let mut i = self.find(b, k);
        while let Some(j) = i {
            let kind = self.raw.entry(j.0).kind;
            if kind == TEXT || kind == NUMBER {
                self.set_value(j, value, None)?;
                return Ok(j);
            }
            i = self.find_next(b, k, j);
        }
        let j = self.push(b, k.0, 1)?;
        self.set_value(j, value, Some(false))?;
        Ok(j)
    }

    /// `S.append`: another `key = value` at the end.
    pub fn append(&self, b: Block, key: &str, value: Token<'_>, quoted: bool) -> Result<Ent, Full> {
        let i = self.push(b, self.id(key)?.0, 1)?;
        self.set_value(i, value, Some(quoted))?;
        Ok(i)
    }

    /// `S.append_block`: `key = { }` (or a bare block, key None) at the end, holding `child` (a new
    /// empty block when None); the child and the entry.
    pub fn append_block(&self, b: Block, key: Option<&str>, child: Option<Block>) -> Result<(Block, Ent), Full> {
        let child = match child {
            Some(c) => c,
            None => self.new_block(0)?,
        };
        let (k, op) = match key {
            Some(k) => (self.id(k)?.0, 1),
            None => (0, 0),
        };
        let i = self.push(b, k, op)?;
        let mut e = self.raw.entry(i.0);
        e.kind = BLOCK;
        e.a = child.0;
        e.b = 0;
        self.raw.set_entry(i.0, e);
        Ok((child, i))
    }

    /// `S.append_entry`: a copy of entry i's record at the end of the block (a block value shared).
    pub fn append_entry(&self, b: Block, i: Ent) -> Result<Ent, Full> {
        self.grow(b, 1)?;
        let mut rec = self.raw.block(b.0);
        let at = rec.first + rec.count;
        self.raw.set_entry(at, self.raw.entry(i.0));
        rec.count += 1;
        self.raw.set_block(b.0, rec);
        self.drop_index(b);
        Ok(Ent(at))
    }

    /// `S.append_value`: a bare value at the end of a list block.
    pub fn append_value(&self, b: Block, value: Token<'_>, quoted: bool) -> Result<Ent, Full> {
        let i = self.push(b, 0, 0)?;
        self.set_value(i, value, Some(quoted))?;
        Ok(i)
    }

    /// `S.insert_at`: `key = value` (key None: a bare value) at position pos (1 the first).
    pub fn insert_at(&self, b: Block, pos: u32, key: Option<&str>, value: Inserted<'_>, quoted: bool) -> Result<Ent, Full> {
        self.grow(b, 1)?;
        let mut rec = self.raw.block(b.0);
        let n = rec.count;
        let pos = pos.min(n + 1);
        let at = rec.first + pos - 1;
        if pos <= n {
            self.raw.copy_entries(at + 1, at, n - pos + 1);
        }
        rec.count = n + 1;
        self.raw.set_block(b.0, rec);
        self.drop_index(b);
        let mut e = self.raw.entry(at);
        e.key = match key {
            Some(k) => self.id(k)?.0,
            None => 0,
        };
        e.op = if key.is_some() { 1 } else { 0 };
        e.flags = 0;
        e.pad = 0;
        match value {
            Inserted::Block(c) => {
                e.kind = BLOCK;
                e.a = c.0;
                e.b = 0;
                self.raw.set_entry(at, e);
            }
            Inserted::Token(t) => {
                self.raw.set_entry(at, e);
                self.set_value(Ent(at), t, Some(quoted))?;
            }
        }
        Ok(Ent(at))
    }

    /// `S.remove_at`: entry i taken out of the block (the others keep their order).
    pub fn remove_at(&self, b: Block, i: Ent) -> bool {
        let mut rec = self.raw.block(b.0);
        if rec.count == 0 || i.0 < rec.first || i.0 > rec.first + rec.count - 1 {
            return false;
        }
        let last = rec.first + rec.count - 1;
        if i.0 < last {
            self.raw.copy_entries(i.0, i.0 + 1, last - i.0);
        }
        rec.count -= 1;
        self.raw.set_block(b.0, rec);
        self.drop_index(b);
        true
    }

    /// `S.clear`: no entries (the capacity kept).
    pub fn clear(&self, b: Block) {
        let mut rec = self.raw.block(b.0);
        rec.count = 0;
        self.raw.set_block(b.0, rec);
        self.drop_index(b);
    }

    /// `S.set_numbers`: the block's entries are these bare numbers.
    pub fn set_numbers(&self, b: Block, values: &[f64]) -> Result<(), Full> {
        let n = values.len() as u32;
        let mut rec = self.raw.block(b.0);
        rec.count = 0;
        self.raw.set_block(b.0, rec);
        self.drop_index(b);
        self.grow(b, n)?;
        let first = self.raw.block(b.0).first;
        for (j, &v) in values.iter().enumerate() {
            let mut e = Entry { kind: NUMBER, ..Entry::default() };
            e.set_num(v);
            self.raw.set_entry(first + j as u32, e);
        }
        let mut rec = self.raw.block(b.0);
        rec.count = n;
        self.raw.set_block(b.0, rec);
        Ok(())
    }

    /// `S.set_key`-like: entry i's key (its block's index dropped without keeping it, as
    /// `world.set_key` does).
    pub fn set_key_at(&self, b: Block, i: Ent, key: &str) -> Result<(), Full> {
        let mut e = self.raw.entry(i.0);
        e.key = self.id(key)?.0;
        self.raw.set_entry(i.0, e);
        let mut rec = self.raw.block(b.0);
        rec.index = 0;
        self.raw.set_block(b.0, rec);
        Ok(())
    }

    /// Entry i made to hold block `child` (`world.set_entry` with a handle).
    pub fn set_block_at(&self, i: Ent, child: Block) {
        let mut e = self.raw.entry(i.0);
        e.kind = BLOCK;
        e.a = child.0;
        e.b = 0;
        self.raw.set_entry(i.0, e);
    }

    // --- text ---------------------------------------------------------------------------------------

    /// `S.write`: the block as `pdxscript.write` writes the same tree, byte for byte.
    pub fn write(&self, root: Block) -> String {
        let mut out = String::with_capacity(1 << 20);
        self.write_entries(root, "", &mut out);
        out
    }

    fn token_text(&self, i: u32, out: &mut String) {
        let e = self.raw.entry(i);
        let quoted = e.flags & VALUE_QUOTED != 0;
        if quoted {
            out.push('"');
        }
        if let Some(t) = self.text(Ent(i)) {
            out.push_str(&t);
        }
        if quoted {
            out.push('"');
        }
    }

    fn write_value(&self, i: u32, indent: &str, out: &mut String) {
        let e = self.raw.entry(i);
        if e.kind != BLOCK {
            self.token_text(i, out);
            return;
        }
        if e.b != 0 {
            out.push_str(&self.str(Str(e.b)));
            out.push(' ');
        }
        let rec = self.raw.block(e.a);
        let range = rec.first..rec.first + rec.count;
        let flat = range.clone().all(|j| {
            let c = self.raw.entry(j);
            c.op == 0 && (c.kind == TEXT || c.kind == NUMBER)
        });
        if flat {
            out.push('{');
            for j in range {
                out.push(' ');
                self.token_text(j, out);
            }
            out.push_str(" }");
        } else {
            out.push_str("{\n");
            let inner = format!("{indent}\t");
            self.write_entries(Block(e.a), &inner, out);
            out.push_str(indent);
            out.push('}');
        }
    }

    fn write_entries(&self, b: Block, indent: &str, out: &mut String) {
        let rec = self.raw.block(b.0);
        for j in rec.first..rec.first + rec.count {
            let e = self.raw.entry(j);
            out.push_str(indent);
            if e.op != 0 {
                let quoted = e.flags & 1 != 0;
                if quoted {
                    out.push('"');
                }
                out.push_str(&self.str(Str(e.key)));
                if quoted {
                    out.push('"');
                }
                out.push(' ');
                out.push_str(op_text(e.op));
                out.push(' ');
                self.write_value(j, indent, out);
            } else if e.kind == COND {
                out.push_str("[[");
                if e.flags & NEGATED != 0 {
                    out.push('!');
                }
                out.push_str(&self.str(Str(e.key)));
                out.push_str("]\n");
                self.write_entries(Block(e.a), &format!("{indent}\t"), out);
                out.push_str(indent);
                out.push(']');
            } else {
                self.write_value(j, indent, out);
            }
            out.push('\n');
        }
    }
}

/// What [`World::insert_at`] puts at the position: a token or a block.
#[derive(Clone, Copy, Debug)]
pub enum Inserted<'a> {
    Token(Token<'a>),
    Block(Block),
}

/// The number cache's markers (NaN payloads no arithmetic makes).
pub(super) const NUM_UNKNOWN: u64 = 0x7ff8_dead_beef_0001;
pub(super) const NUM_NONE: u64 = 0x7ff8_dead_beef_0002;

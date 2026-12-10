//! The store's records as Rust sees them, and the only `unsafe` of the world API.
//!
//! The layout is `sim/lua/engine/store/core.lua`'s `ffi.cdef` (and `store.rs`'s [`Header`]):
//!
//! ```text
//! pdx_entry  16 bytes   key u32 | kind u8 | op u8 | flags u8 | pad u8 | v: { a u32, b u32 } or num f64
//! pdx_block  16 bytes   first u32 | count u32 | cap u32 | index u32
//! pdx_alloc  24 bytes   e_lo, e_hi, b_lo, b_hi, i_lo, i_hi (a state's allocation chunks)
//! ```
//!
//! [`Raw`] reads and writes records by value (never a Rust reference into the regions, which the
//! Lua states write too), with every id checked against the region's capacity, so the safe API
//! above it cannot touch memory outside the store whatever ids it is given. Strings are the one
//! borrow handed out: interned text never moves and never changes.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::store::{Header, Store};

/// Entry kinds (`core.lua`: TEXT, NUMBER, BLOCK, COND).
pub const TEXT: u8 = 1;
pub const NUMBER: u8 = 2;
pub const BLOCK: u8 = 3;
pub const COND: u8 = 4;

/// Entry flags: the key quoted, the value quoted, a negated condition.
pub const KEY_QUOTED: u8 = 1;
pub const VALUE_QUOTED: u8 = 2;
pub const NEGATED: u8 = 4;

/// The platform's slots of `Header::counters` (`core.lua`: SLOT_MAIN_ALLOC, SLOT_EMPTY_IX).
pub const SLOT_MAIN_ALLOC: usize = 63;
pub const SLOT_EMPTY_IX: usize = 62;

/// The root slot of the world's object registry (`engine.store.world`: the world's root block,
/// each store's holder block and its ids in the engine's order).
pub const ROOT_OBJECTS: usize = 12;

/// One `pdx_entry`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    pub key: u32,
    pub kind: u8,
    pub op: u8,
    pub flags: u8,
    pub pad: u8,
    /// `v.u.a`: a string id or a block id (the low half of `v.num`)
    pub a: u32,
    /// `v.u.b`: a typed block's tag (the high half of `v.num`)
    pub b: u32,
}

impl Entry {
    /// `v.num`
    #[inline]
    pub fn num(&self) -> f64 {
        f64::from_bits(((self.b as u64) << 32) | self.a as u64)
    }
    #[inline]
    pub fn set_num(&mut self, v: f64) {
        let bits = v.to_bits();
        self.a = bits as u32;
        self.b = (bits >> 32) as u32;
    }
}

/// One `pdx_block`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockRec {
    pub first: u32,
    pub count: u32,
    pub cap: u32,
    pub index: u32,
}

/// One `pdx_alloc`: a state's current chunks of entries, blocks and index slots.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Alloc {
    pub e_lo: u32,
    pub e_hi: u32,
    pub b_lo: u32,
    pub b_hi: u32,
    pub i_lo: u32,
    pub i_hi: u32,
}

const _: () = assert!(std::mem::size_of::<Entry>() == 16);
const _: () = assert!(std::mem::size_of::<BlockRec>() == 16);
const _: () = assert!(std::mem::size_of::<Alloc>() == 24);

/// The store's regions, for record-level access. Holds the store alive.
pub struct Raw {
    store: Arc<Store>,
    h: *mut Header,
    entries: *mut Entry,
    blocks: *mut BlockRec,
    index: *mut u32,
    cap_entries: u32,
    cap_blocks: u32,
    cap_index: u32,
    alloc: *mut Alloc,
}

/// A full region (`core.lua`'s "the store is full").
#[derive(Debug, Clone)]
pub struct Full(pub &'static str);

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the store is full ({})", self.0)
    }
}

impl Raw {
    pub fn new(store: Arc<Store>) -> Result<Raw, Full> {
        let h = store.header().0;
        // SAFETY: the header lives as long as `store`, which we hold; its region pointers and
        // capacities never change after Store::new
        let hd = unsafe { &*h };
        Ok(Raw {
            alloc: Raw::main_alloc(h)?,
            h,
            entries: hd.entries as *mut Entry,
            blocks: hd.blocks as *mut BlockRec,
            index: hd.index,
            cap_entries: hd.cap_entries,
            cap_blocks: hd.cap_blocks,
            cap_index: hd.cap_index,
            store,
        })
    }

    /// The address of block record b (a Lua `pdx_handle`'s pointer: `B + bid`).
    pub fn block_addr(&self, b: u32) -> usize {
        self.blocks as usize + b as usize * std::mem::size_of::<BlockRec>()
    }

    /// The number of block records the store has room for.
    pub fn cap_blocks(&self) -> u32 {
        self.cap_blocks
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    #[inline]
    fn hd(&self) -> &Header {
        // SAFETY: see Raw::new; the atomics and the function pointers are the shared parts
        unsafe { &*self.h }
    }

    // --- records -------------------------------------------------------------------------------

    #[inline]
    pub fn entry(&self, i: u32) -> Entry {
        assert!(i < self.cap_entries, "entry {i} out of the store");
        // SAFETY: in the region (checked); a plain copy of 16 bytes no other thread writes now
        // (the phase discipline: the main thread writes in serial phases)
        unsafe { self.entries.add(i as usize).read() }
    }

    #[inline]
    pub fn set_entry(&self, i: u32, e: Entry) {
        assert!(i < self.cap_entries, "entry {i} out of the store");
        // SAFETY: as `entry`
        unsafe { self.entries.add(i as usize).write(e) }
    }

    /// `n` entries moved from `src` to `dst` (the ranges may overlap: `ffi.copy`'s memmove).
    pub fn copy_entries(&self, dst: u32, src: u32, n: u32) {
        if n == 0 {
            return;
        }
        assert!(dst as u64 + n as u64 <= self.cap_entries as u64 && src as u64 + n as u64 <= self.cap_entries as u64);
        // SAFETY: both ranges in the region (checked); ptr::copy allows overlap
        unsafe { std::ptr::copy(self.entries.add(src as usize), self.entries.add(dst as usize), n as usize) }
    }

    #[inline]
    pub fn block(&self, b: u32) -> BlockRec {
        assert!(b < self.cap_blocks, "block {b} out of the store");
        // SAFETY: as `entry`
        unsafe { self.blocks.add(b as usize).read() }
    }

    #[inline]
    pub fn set_block(&self, b: u32, r: BlockRec) {
        assert!(b < self.cap_blocks, "block {b} out of the store");
        // SAFETY: as `entry`
        unsafe { self.blocks.add(b as usize).write(r) }
    }

    #[inline]
    pub fn ix(&self, s: u32) -> u32 {
        assert!(s < self.cap_index, "index slot {s} out of the store");
        // SAFETY: as `entry`
        unsafe { self.index.add(s as usize).read() }
    }

    #[inline]
    pub fn set_ix(&self, s: u32, v: u32) {
        assert!(s < self.cap_index, "index slot {s} out of the store");
        // SAFETY: as `entry`
        unsafe { self.index.add(s as usize).write(v) }
    }

    // --- regions -------------------------------------------------------------------------------

    /// `reserve(region, n)`: the first of n records of a region (0 entries, 1 blocks, 2 index).
    pub fn reserve(&self, region: u32, n: u32) -> Result<u32, Full> {
        let f = (self.hd().reserve)(self.h, region, n);
        if f == u32::MAX {
            return Err(Full(["entries", "blocks", "index"][region.min(2) as usize]));
        }
        Ok(f)
    }

    pub fn reserve_bytes(&self, n: u64) -> Result<u64, Full> {
        let f = (self.hd().reserve_bytes)(self.h, n);
        if f == u64::MAX {
            return Err(Full("bytes"));
        }
        Ok(f)
    }

    pub fn root(&self, slot: usize) -> u32 {
        // SAFETY: a u32 in the header; the main thread is the only writer of the roots
        unsafe { std::ptr::addr_of!((*self.h).roots[slot]).read() }
    }

    pub fn set_root(&self, slot: usize, v: u32) {
        // SAFETY: as `root`
        unsafe { std::ptr::addr_of_mut!((*self.h).roots[slot]).write(v) }
    }

    pub fn counter(&self, slot: usize) -> u64 {
        self.hd().counters[slot].load(Ordering::Acquire)
    }

    pub fn set_counter(&self, slot: usize, v: u64) {
        self.hd().counters[slot].store(v, Ordering::Release)
    }

    /// The main state's `pdx_alloc` (`core.lua`: H.counters[SLOT_MAIN_ALLOC] is its offset in the
    /// raw bytes plus one), made here when the Lua side has not made it yet: Rust and the main Lua
    /// state allocate from the same chunks.
    fn main_alloc(h: *mut Header) -> Result<*mut Alloc, Full> {
        // SAFETY: see Raw::new
        let hd = unsafe { &*h };
        let mut off = hd.counters[SLOT_MAIN_ALLOC].load(Ordering::Acquire);
        if off == 0 {
            let o = (hd.reserve_bytes)(h, std::mem::size_of::<Alloc>() as u64);
            if o == u64::MAX {
                return Err(Full("bytes"));
            }
            // SAFETY: freshly reserved bytes of the region
            unsafe { (hd.bytes.add(o as usize) as *mut Alloc).write(Alloc::default()) };
            hd.counters[SLOT_MAIN_ALLOC].store(o + 1, Ordering::Release);
            off = o + 1;
        }
        let off = off - 1;
        assert!(off + std::mem::size_of::<Alloc>() as u64 <= hd.cap_bytes);
        // SAFETY: in the bytes region (checked), 8-aligned as reserve_bytes gives; never moves
        Ok(unsafe { hd.bytes.add(off as usize) as *mut Alloc })
    }

    /// The main state's chunks.
    #[inline]
    pub fn alloc(&self) -> Alloc {
        // SAFETY: see main_alloc; written only by the main thread (Lua or Rust, in turn)
        unsafe { self.alloc.read() }
    }

    #[inline]
    pub fn set_alloc(&self, a: Alloc) {
        // SAFETY: as `alloc`
        unsafe { self.alloc.write(a) }
    }

    // --- strings -------------------------------------------------------------------------------

    pub fn n_strings(&self) -> u32 {
        self.hd().n_str.load(Ordering::Acquire)
    }

    /// The bytes of string `id`. Interned text never moves or changes, so the slice lives as long
    /// as the store.
    pub fn str_bytes(&self, id: u32) -> &[u8] {
        let hd = self.hd();
        assert!(id < hd.n_str.load(Ordering::Acquire), "string {id} not interned");
        // SAFETY: string `id` is interned (checked): its offset and length were written before
        // n_str was published (Release) and are never written again; its bytes are in the region
        unsafe {
            let off = *hd.str_off.add(id as usize) as usize;
            let len = *hd.str_len.add(id as usize) as usize;
            std::slice::from_raw_parts(hd.str_bytes.add(off), len)
        }
    }

    /// The id of `text`, interned if new.
    pub fn intern(&self, text: &[u8]) -> Result<u32, Full> {
        let id = (self.hd().intern)(self.h, text.as_ptr(), text.len());
        if id == u32::MAX {
            return Err(Full("strings"));
        }
        Ok(id)
    }

    /// The id of `text` if it was ever interned (0 is the empty string's).
    pub fn lookup(&self, text: &[u8]) -> Option<u32> {
        let id = (self.hd().lookup)(self.h, text.as_ptr(), text.len());
        (id != 0 || text.is_empty()).then_some(id)
    }
}


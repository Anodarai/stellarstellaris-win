//! Function hooks that can be installed while the game runs (was src/dll/code_hook.cpp).
//!
//! The target changes in one atomic 8-byte store: its first 5 bytes become a jmp to a relay next to
//! it, which jumps to the replacement. The instructions the jmp covers move to a trampoline (those
//! relative to RIP with their displacement rewritten, a near call made absolute), followed by a
//! jump back to the rest of the target; the other threads keep running.
//!
//! A thread that is between two of the moved instructions when the jmp lands would resume in the
//! middle of the jmp, so the moved instructions should be one instruction of 5 bytes or more (a
//! function prologue like `mov [rsp+0x10], rbx`). Otherwise the hook still works, but only if no
//! thread is there at that moment.
//!
//! Relays and trampolines share memory: each hook takes a slot of 128 bytes in a 64 KB block within
//! reach of a rel32 jmp from its target, so that thousands of hooks (the profiler's) take a few
//! blocks. Installing makes no heap allocation: the profiler installs its hooks while every other
//! thread is suspended, and one of them may hold the heap's lock.

use crate::decode::{decode, Flow};
use crate::memory::{Memory, Process};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// the relay (16 bytes), then the trampoline (at most 110)
const SLOT: usize = 128;
/// the allocation granularity of Windows
const BLOCK: usize = 64 * 1024;
const MAX_BLOCKS: usize = 1024;
const MAX_MOVED: usize = 6;

#[derive(Clone, Copy)]
struct Block {
    base: usize,
    used: usize,
}

struct Blocks {
    blocks: [Block; MAX_BLOCKS],
    count: usize,
}

static BLOCKS: Mutex<Blocks> = Mutex::new(Blocks { blocks: [Block { base: 0, used: 0 }; MAX_BLOCKS], count: 0 });

/// whether a rel32 jmp ending at `from` reaches all of [to, to + size)
fn in_reach(from: usize, to: usize, size: usize) -> bool {
    let low = to as i64 - from as i64;
    let high = low + size as i64;
    low >= i32::MIN as i64 && high <= i32::MAX as i64
}

/// A block with a free slot within reach of the jmp at `target` (a new one if none).
fn block_near(b: &mut Blocks, target: usize) -> Option<usize> {
    for i in 0..b.count {
        if b.blocks[i].used + SLOT <= BLOCK && in_reach(target + 5, b.blocks[i].base, BLOCK) {
            return Some(i);
        }
    }
    if b.count == MAX_BLOCKS {
        return None;
    }
    // the nearest free 64 KB, above or below the target
    let start = target & !(BLOCK - 1);
    let mut step = BLOCK;
    while step < 0x7FFF_0000 {
        for candidate in [start.wrapping_add(step), if start > step { start - step } else { 0 }] {
            if candidate == 0 || !in_reach(target + 5, candidate, BLOCK) {
                continue;
            }
            // SAFETY: reserving and committing fresh memory at a free address
            let base = unsafe { VirtualAlloc(candidate as *const _, BLOCK, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READ) };
            if !base.is_null() {
                let i = b.count;
                b.blocks[i] = Block { base: base as usize, used: 0 };
                b.count += 1;
                return Some(i);
            }
        }
        step += BLOCK;
    }
    None
}

#[derive(Clone, Copy, Default)]
struct Relocation {
    /// of the instruction in the moved bytes
    offset: usize,
    length: usize,
    /// the address its operand refers to, or its call's target
    target: u64,
    /// its 32-bit displacement is rewritten for the new place
    rip_relative: bool,
    /// a near call: made absolute
    call: bool,
}

/// How many bytes of whole instructions at the start of `code` (at `address`) cover 5 bytes; the
/// instructions in `moved`. Those relative to RIP and near calls can run from the trampoline once
/// relocated; other transfers of control cannot.
fn bytes_to_move(code: &[u8], address: u64, moved: &mut [Relocation; MAX_MOVED], count: &mut usize) -> Result<usize, &'static str> {
    let mut bytes = 0usize;
    *count = 0;
    while bytes < 5 {
        let i = decode(&code[bytes..], address + bytes as u64).ok_or("cannot decode the first instructions of the target")?;
        let call = i.flow == Flow::Call && i.target != 0;
        if i.flow != Flow::Next && !call && i.flow != Flow::IndirectCall {
            return Err("the first instructions of the target transfer control");
        }
        if *count >= MAX_MOVED {
            return Err("too many instructions at the start of the target");
        }
        moved[*count] = Relocation { offset: bytes, length: i.length, target: i.target, rip_relative: i.rip_relative, call };
        *count += 1;
        bytes += i.length;
    }
    Ok(bytes)
}

/// Rewrites the displacement of a relocated instruction now at `at` (its bytes as they were at
/// `from`). The displacement is the 4 bytes of the instruction that hold target - (from + length);
/// the instruction decoded at its new place must refer to the same target.
unsafe fn relocate(at: *mut u8, from: u64, r: &Relocation) -> Result<(), &'static str> {
    let old_disp = r.target as i64 - (from + r.length as u64) as i64;
    let new_disp = r.target as i64 - (at as u64 + r.length as u64) as i64;
    let new32 = i32::try_from(new_disp).map_err(|_| "an instruction relative to RIP cannot reach its operand from the trampoline")?;
    let old32 = old_disp as i32;
    let bytes = std::slice::from_raw_parts_mut(at, r.length);
    let mut found = None;
    let mut i = r.length as isize - 4;
    while i >= 1 {
        let k = i as usize;
        if bytes[k..k + 4] == old32.to_le_bytes() {
            if found.is_some() {
                return Err("the displacement of an instruction relative to RIP is ambiguous");
            }
            found = Some(k);
        }
        i -= 1;
    }
    let k = found.ok_or("cannot find the displacement of an instruction relative to RIP")?;
    bytes[k..k + 4].copy_from_slice(&new32.to_le_bytes());
    match decode(bytes, at as u64) {
        Some(c) if c.length == r.length && c.target == r.target => Ok(()),
        _ => Err("a relocated instruction does not refer to its operand"),
    }
}

/// `jmp [rip+0]` followed by the address: 14 bytes.
unsafe fn write_absolute_jump(at: *mut u8, to: u64) {
    let jmp: [u8; 6] = [0xFF, 0x25, 0, 0, 0, 0];
    std::ptr::copy_nonoverlapping(jmp.as_ptr(), at, 6);
    std::ptr::copy_nonoverlapping(to.to_le_bytes().as_ptr(), at.add(6), 8);
}

/// Redirects the function at `target` to `replacement` while the game keeps running. `original`
/// receives the address of a function that runs the original code; it is set before the target
/// changes, so the replacement can call it from its first run. The first instructions of the
/// target (5 bytes or more) move to a trampoline: they must not transfer control; those relative
/// to RIP are relocated.
///
/// # Safety
/// `target` must be the start of a function of this process that follows the x64 calling
/// convention, and `replacement` a function with the same signature.
pub unsafe fn install(target: usize, replacement: usize, original: &AtomicUsize) -> Result<(), &'static str> {
    let mut code = [0u8; 32];
    if !Process.read(target as u64, &mut code) {
        return Err("cannot read the target");
    }
    if code[0] == 0xE9 || code[0] == 0xEB {
        return Err("the target starts with a jmp (hooked already?)");
    }
    let mut moved_list = [Relocation::default(); MAX_MOVED];
    let mut moved_count = 0;
    let moved = bytes_to_move(&code, target as u64, &mut moved_list, &mut moved_count)?;

    // the 5-byte jmp has to land in one aligned 8-byte word
    let word = target & !7;
    let offset = target - word;
    if offset + 5 > 8 {
        return Err("the target is not aligned so that the jmp can be written at once");
    }

    // relay at +0, trampoline at +16, in a slot within reach of a rel32 jmp; the slot is taken
    // (its block's `used` advanced) only once the hook is in
    let mut blocks = BLOCKS.lock().unwrap_or_else(|e| e.into_inner());
    let bi = block_near(&mut blocks, target).ok_or("no free memory near the target")?;
    let page = blocks.blocks[bi].base + blocks.blocks[bi].used;
    let distance = page as i64 - (target + 5) as i64;
    let mut protect = 0u32;
    if VirtualProtect(page as *const _, SLOT, PAGE_EXECUTE_READWRITE, &mut protect) == 0 {
        return Err("VirtualProtect failed on the hook's slot");
    }
    let page_ptr = page as *mut u8;
    write_absolute_jump(page_ptr, replacement as u64);
    let trampoline = page_ptr.add(16);
    let mut p = trampoline;
    for r in &moved_list[..moved_count] {
        if r.call {
            // call [rip+2]; jmp +8; the target: the call returns into the trampoline
            let call: [u8; 8] = [0xFF, 0x15, 0x02, 0x00, 0x00, 0x00, 0xEB, 0x08];
            std::ptr::copy_nonoverlapping(call.as_ptr(), p, 8);
            std::ptr::copy_nonoverlapping(r.target.to_le_bytes().as_ptr(), p.add(8), 8);
            p = p.add(16);
            continue;
        }
        std::ptr::copy_nonoverlapping(code.as_ptr().add(r.offset), p, r.length);
        if r.rip_relative {
            if let Err(e) = relocate(p, target as u64 + r.offset as u64, r) {
                VirtualProtect(page as *const _, SLOT, PAGE_EXECUTE_READ, &mut protect);
                return Err(e);
            }
        }
        p = p.add(r.length);
    }
    write_absolute_jump(p, (target + moved) as u64);
    VirtualProtect(page as *const _, SLOT, PAGE_EXECUTE_READ, &mut protect);
    FlushInstructionCache(GetCurrentProcess(), page as *const _, SLOT);

    // the jmp; the replacement can run as soon as it is written
    original.store(trampoline as usize, Ordering::SeqCst);
    if VirtualProtect(word as *const _, 8, PAGE_EXECUTE_READWRITE, &mut protect) == 0 {
        original.store(0, Ordering::SeqCst);
        return Err("VirtualProtect failed on the target");
    }
    let cell = AtomicI64::from_ptr(word as *mut i64);
    let before = cell.load(Ordering::SeqCst);
    let before_bytes = before.to_le_bytes();
    let mut ignored = 0u32;
    if before_bytes[offset..] != code[..8 - offset] {
        VirtualProtect(word as *const _, 8, protect, &mut ignored);
        original.store(0, Ordering::SeqCst);
        return Err("the target changed while the hook was prepared");
    }
    let mut after_bytes = before_bytes;
    after_bytes[offset] = 0xE9;
    after_bytes[offset + 1..offset + 5].copy_from_slice(&(distance as i32).to_le_bytes());
    let written = cell.compare_exchange(before, i64::from_le_bytes(after_bytes), Ordering::SeqCst, Ordering::SeqCst).is_ok();
    VirtualProtect(word as *const _, 8, protect, &mut ignored);
    FlushInstructionCache(GetCurrentProcess(), word as *const _, 8);
    if !written {
        original.store(0, Ordering::SeqCst);
        return Err("the target changed while the hook was installed");
    }
    blocks.blocks[bi].used += SLOT;
    Ok(())
}

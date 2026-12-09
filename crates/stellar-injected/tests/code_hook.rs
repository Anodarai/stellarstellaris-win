//! code_hook::install on hand-assembled functions in executable memory: a plain prologue, a
//! RIP-relative first instruction, a near call within the first 5 bytes, a target beginning with a
//! jmp, a target the jmp cannot be written to at once. Each hooked function is called through the
//! hook and through the trampoline.
#![cfg(windows)]

use stellar_injected::code_hook::install;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE};

type F2 = unsafe extern "C" fn(u64, u64) -> u64;

/// A page of executable memory with `code` at `offset`; returns the address of the code.
fn page() -> *mut u8 {
    // SAFETY: a fresh page
    let p = unsafe { VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE) } as *mut u8;
    assert!(!p.is_null());
    p
}

fn put(p: *mut u8, offset: usize, code: &[u8]) -> usize {
    // SAFETY: inside the page
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), p.add(offset), code.len()) };
    p as usize + offset
}

static ORIGINAL_1: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn times_ten(a: u64, b: u64) -> u64 {
    let f: F2 = std::mem::transmute(ORIGINAL_1.load(Ordering::SeqCst));
    f(a, b) * 10
}

#[test]
fn plain_prologue() {
    let p = page();
    // mov [rsp+10h], rbx; lea rax, [rcx+rdx]; mov rbx, [rsp+10h]; ret
    let f = put(p, 0x10, &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x8d, 0x04, 0x11, 0x48, 0x8b, 0x5c, 0x24, 0x10, 0xc3]);
    let call: F2 = unsafe { std::mem::transmute(f) };
    assert_eq!(unsafe { call(2, 3) }, 5);
    unsafe { install(f, times_ten as *const () as usize, &ORIGINAL_1) }.unwrap();
    assert_eq!(unsafe { call(2, 3) }, 50);
    let original: F2 = unsafe { std::mem::transmute(ORIGINAL_1.load(Ordering::SeqCst)) };
    assert_eq!(unsafe { original(2, 3) }, 5);
    // hooked already: it begins with a jmp now
    let again = AtomicUsize::new(0);
    assert!(unsafe { install(f, times_ten as *const () as usize, &again) }.is_err());
}

static ORIGINAL_2: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn plus_one(a: u64, b: u64) -> u64 {
    let f: F2 = std::mem::transmute(ORIGINAL_2.load(Ordering::SeqCst));
    f(a, b) + 1
}

#[test]
fn rip_relative_first() {
    let p = page();
    // data at +0x800: 42
    put(p, 0x800, &42u64.to_le_bytes());
    // at +0x20: mov rax, [rip+disp] (7 bytes, disp to +0x800); add rax, rcx; ret
    let disp = (0x800i32 - (0x20 + 7)).to_le_bytes();
    let f = put(p, 0x20, &[0x48, 0x8b, 0x05, disp[0], disp[1], disp[2], disp[3], 0x48, 0x01, 0xc8, 0xc3]);
    let call: F2 = unsafe { std::mem::transmute(f) };
    assert_eq!(unsafe { call(8, 0) }, 50);
    unsafe { install(f, plus_one as *const () as usize, &ORIGINAL_2) }.unwrap();
    assert_eq!(unsafe { call(8, 0) }, 51);
}

static ORIGINAL_3: AtomicUsize = AtomicUsize::new(0);
unsafe extern "C" fn doubled(a: u64, b: u64) -> u64 {
    let f: F2 = std::mem::transmute(ORIGINAL_3.load(Ordering::SeqCst));
    f(a, b) * 2
}

#[test]
fn call_in_the_first_bytes() {
    let p = page();
    // helper at +0x100: mov eax, 7; ret
    put(p, 0x100, &[0xb8, 7, 0, 0, 0, 0xc3]);
    // at +0x40: sub rsp, 28h; call helper; add rsp, 28h; add rax, rcx; ret
    let rel = (0x100i32 - (0x40 + 4 + 5)).to_le_bytes();
    let f = put(p, 0x40, &[0x48, 0x83, 0xec, 0x28, 0xe8, rel[0], rel[1], rel[2], rel[3], 0x48, 0x83, 0xc4, 0x28, 0x48, 0x01, 0xc8, 0xc3]);
    let call: F2 = unsafe { std::mem::transmute(f) };
    assert_eq!(unsafe { call(1, 0) }, 8);
    unsafe { install(f, doubled as *const () as usize, &ORIGINAL_3) }.unwrap();
    assert_eq!(unsafe { call(1, 0) }, 16);
}

#[test]
fn refusals() {
    let p = page();
    let o = AtomicUsize::new(0);
    // jmp rel32 first
    let f = put(p, 0x60, &[0xe9, 0, 0, 0, 0, 0xc3]);
    assert!(unsafe { install(f, times_ten as *const () as usize, &o) }.is_err());
    // a conditional branch in the first 5 bytes
    let f = put(p, 0x80, &[0x48, 0x85, 0xc9, 0x74, 0x01, 0x90, 0xc3]);
    assert_eq!(unsafe { install(f, times_ten as *const () as usize, &o) }, Err("the first instructions of the target transfer control"));
    // the jmp would straddle an 8-byte word: at +0xa5
    let f = put(p, 0xa5, &[0x48, 0x89, 0x5c, 0x24, 0x10, 0xc3]);
    assert_eq!(
        unsafe { install(f, times_ten as *const () as usize, &o) },
        Err("the target is not aligned so that the jmp can be written at once")
    );
    assert_eq!(o.load(Ordering::SeqCst), 0);
}

//! version.dll for the game's folder: the loader that runs before the game (was
//! src/proxy/version_proxy.cpp).
//!
//! stellaris.exe imports VERSION.dll, and Windows looks for it in the application's folder first: a
//! version.dll there is loaded with the game, before any of the game's code runs. This one forwards
//! the 17 functions of the real version.dll (System32) and, in a thread of its own, loads
//! stellar-injected.dll and calls its `stellar_start`. stellar-injected.dll is:
//!   - the first line of stellarstellaris.txt next to this file, if there is one (a full path, or a
//!     path relative to this file's folder);
//!   - else stellarstellaris\stellar-injected.dll next to this file (where install.ps1 puts it);
//!   - else stellar-injected.dll next to this file.
//!
//! Removing version.dll from the game's folder removes StellarStellaris (uninstall).
//!
//! install.ps1 recognizes this file by the UTF-16 text "version.dll (StellarStellaris)" in it.

#![allow(non_snake_case)]

use std::ffi::{c_void, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, SetLastError, ERROR_PROC_NOT_FOUND, HINSTANCE, HMODULE};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::CreateThread;

/// UTF-16 of an ASCII text, NUL-terminated, at compile time (`wide!("text")`).
const fn wide_of<const N: usize>(s: &str) -> [u16; N] {
    let b = s.as_bytes();
    let mut out = [0u16; N];
    let mut i = 0;
    while i < b.len() && i < N - 1 {
        out[i] = b[i] as u16;
        i += 1;
    }
    out
}

macro_rules! wide {
    ($s:expr) => {{
        const N: usize = $s.len() + 1;
        const W: [u16; N] = wide_of::<N>($s);
        &W
    }};
}

static NO_DLL: &[u16] = wide!("version.dll (StellarStellaris): cannot load stellar-injected.dll\n");
static NO_START: &[u16] = wide!("version.dll (StellarStellaris): stellar-injected.dll has no stellar_start\n");

static SELF: AtomicUsize = AtomicUsize::new(0);
static REAL: AtomicUsize = AtomicUsize::new(0);

fn wide_z(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// The real version.dll (System32), loaded on first use; 0 if it cannot be.
fn real_module() -> HMODULE {
    let m = REAL.load(Ordering::Acquire);
    if m != 0 {
        return m as HMODULE;
    }
    let mut path = [0u16; 300];
    // SAFETY: the buffer holds path.len() characters
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n + 13 >= path.len() {
        return std::ptr::null_mut();
    }
    for (i, c) in "\\version.dll".encode_utf16().enumerate() {
        path[n + i] = c;
    }
    // SAFETY: a NUL-terminated path (the buffer was zeroed)
    let module = unsafe { LoadLibraryW(path.as_ptr()) };
    REAL.store(module as usize, Ordering::Release);
    module
}

/// The functions of version.dll take at most 8 arguments, all integers or pointers. A forwarder
/// passes 8 on (the ones the caller did not pass are whatever its stack holds there, and the real
/// function does not read them) and returns what the real one returns.
type Forwarded = unsafe extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> usize;

macro_rules! forward {
    ($($name:ident),* $(,)?) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, h: usize) -> usize {
            static FUNCTION: AtomicUsize = AtomicUsize::new(0);
            let mut p = FUNCTION.load(Ordering::Acquire);
            if p == 0 {
                let module = real_module();
                if !module.is_null() {
                    p = GetProcAddress(module, concat!(stringify!($name), "\0").as_ptr()).map_or(0, |f| f as usize);
                    FUNCTION.store(p, Ordering::Release);
                }
            }
            if p == 0 {
                SetLastError(ERROR_PROC_NOT_FOUND);
                return 0;
            }
            let real: Forwarded = std::mem::transmute(p);
            real(a, b, c, d, e, f, g, h)
        }
    )*};
}

forward!(
    GetFileVersionInfoA,
    GetFileVersionInfoByHandle,
    GetFileVersionInfoExA,
    GetFileVersionInfoExW,
    GetFileVersionInfoSizeA,
    GetFileVersionInfoSizeExA,
    GetFileVersionInfoSizeExW,
    GetFileVersionInfoSizeW,
    GetFileVersionInfoW,
    VerFindFileA,
    VerFindFileW,
    VerInstallFileA,
    VerInstallFileW,
    VerLanguageNameA,
    VerLanguageNameW,
    VerQueryValueA,
    VerQueryValueW,
);

/// Where stellar-injected.dll is (see the top of this file).
fn injected_path(here: &std::path::Path) -> PathBuf {
    let mut dll = here.join("stellarstellaris").join("stellar-injected.dll");
    if !dll.exists() {
        dll = here.join("stellar-injected.dll");
    }
    // stellarstellaris.txt: the path of stellar-injected.dll (UTF-8, first line), full or relative
    // to this file's folder
    if let Ok(bytes) = std::fs::read(here.join("stellarstellaris.txt")) {
        let text = String::from_utf8_lossy(&bytes);
        let line = text.lines().next().unwrap_or("").trim_end_matches([' ', '\r', '\n']);
        let line = line.trim_start_matches('\u{feff}');
        if !line.is_empty() {
            let b = line.as_bytes();
            let full = (b.len() > 1 && b[1] == b':') || line.starts_with("\\\\");
            dll = if full { PathBuf::from(line) } else { here.join(line) };
        }
    }
    dll
}

unsafe extern "system" fn start_stellar(_: *mut c_void) -> u32 {
    // the folder of this file
    let mut buf = vec![0u16; 32768];
    let n = GetModuleFileNameW(SELF.load(Ordering::Acquire) as HMODULE, buf.as_mut_ptr(), buf.len() as u32) as usize;
    if n == 0 || n >= buf.len() {
        return 1;
    }
    let me = PathBuf::from(OsString::from_wide(&buf[..n]));
    let Some(here) = me.parent() else { return 1 };
    let dll = injected_path(here);
    let module = LoadLibraryW(wide_z(dll.as_os_str()).as_ptr());
    if module.is_null() {
        OutputDebugStringW(NO_DLL.as_ptr());
        return 1;
    }
    match GetProcAddress(module, c"stellar_start".as_ptr().cast()) {
        Some(start) => {
            let start: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(start);
            start(std::ptr::null_mut())
        }
        None => {
            OutputDebugStringW(NO_START.as_ptr());
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(instance: HINSTANCE, reason: u32, _: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        SELF.store(instance as usize, Ordering::Release);
        DisableThreadLibraryCalls(instance);
        // the thread runs once the loader lock is released, while the game starts
        let thread = CreateThread(std::ptr::null(), 0, Some(start_stellar), std::ptr::null(), 0, std::ptr::null_mut());
        if !thread.is_null() {
            CloseHandle(thread);
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_is_utf16() {
        let s: String = char::decode_utf16(NO_DLL.iter().copied().take_while(|&c| c != 0)).map(|c| c.unwrap()).collect();
        assert!(s.contains("version.dll (StellarStellaris)"));
        assert!(s.ends_with('\n'));
    }

    #[test]
    fn paths() {
        let dir = std::env::temp_dir().join(format!("stellar-proxy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(injected_path(&dir), dir.join("stellar-injected.dll"));
        std::fs::create_dir_all(dir.join("stellarstellaris")).unwrap();
        std::fs::write(dir.join("stellarstellaris").join("stellar-injected.dll"), b"").unwrap();
        assert_eq!(injected_path(&dir), dir.join("stellarstellaris").join("stellar-injected.dll"));
        std::fs::write(dir.join("stellarstellaris.txt"), "dev\\x.dll\r\n").unwrap();
        assert_eq!(injected_path(&dir), dir.join("dev\\x.dll"));
        std::fs::write(dir.join("stellarstellaris.txt"), "D:\\y\\stellar-injected.dll\n").unwrap();
        assert_eq!(injected_path(&dir), PathBuf::from("D:\\y\\stellar-injected.dll"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

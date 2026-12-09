//! This process: the game's module and this DLL's path (was the fields `module_base`,
//! `module_path`, `dll_path` of the Lua `stellar` module).

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};

pub fn module_path(module: HMODULE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: the buffer holds buf.len() characters
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(OsString::from_wide(&buf[..n])))
}

/// The executable of this process (`stellaris.exe` in the game): its load address and file.
pub fn main_module() -> Option<(u64, PathBuf)> {
    // SAFETY: null names the process's executable
    let module = unsafe { GetModuleHandleW(std::ptr::null()) };
    if module.is_null() {
        return None;
    }
    Some((module as u64, module_path(module)?))
}

/// The module that holds this code (stellar-injected.dll) and its file.
pub fn this_module() -> Option<(u64, PathBuf)> {
    let mut module: HMODULE = std::ptr::null_mut();
    // SAFETY: an address inside this module, the handle written to `module`
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            this_module as *const u16,
            &mut module,
        )
    };
    if ok == 0 {
        return None;
    }
    Some((module as u64, module_path(module)?))
}

pub fn thread_id() -> u32 {
    // SAFETY: no arguments
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

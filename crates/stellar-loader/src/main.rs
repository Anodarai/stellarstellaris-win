//! stellar-loader: loads stellar-injected.dll into a running Stellaris and starts it (was
//! src/loader/main.cpp and InjectPayload in src/hooking/windows.cpp).
//!
//!   stellar-loader [<path of stellar-injected.dll>]
//!
//! The DLL is by default stellar-injected.dll next to this program. The game must already run; it
//! has then read its script with its own lexer (the proxy version.dll loads the DLL before that,
//! and is the normal way). Once per game: a DLL already loaded is not loaded again.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, FreeLibrary, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW, MODULEENTRY32W, PROCESSENTRY32W,
    TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, DONT_RESOLVE_DLL_REFERENCES};
use windows_sys::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{CreateRemoteThread, GetExitCodeThread, OpenProcess, WaitForSingleObject, INFINITE, PROCESS_ALL_ACCESS};

const PAYLOAD: &str = "stellar-injected.dll";

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn fail(what: &str) -> ! {
    // SAFETY: no arguments
    let code = unsafe { GetLastError() };
    eprintln!("{what} (error {code})");
    std::process::exit(1);
}

fn find_pid(name: &str) -> Option<u32> {
    // SAFETY: a snapshot of the processes, walked with a sized entry
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            if from_wide(&e.szExeFile).eq_ignore_ascii_case(name) {
                found = Some(e.th32ProcessID);
                break;
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
        found
    }
}

/// The base address of a module of process `pid`, by file name.
fn module_base(pid: u32, name: &str) -> Option<u64> {
    // SAFETY: a snapshot of the modules, walked with a sized entry
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: MODULEENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = None;
        let mut ok = Module32FirstW(snap, &mut e);
        while ok != 0 {
            if from_wide(&e.szModule).eq_ignore_ascii_case(name) {
                found = Some(e.modBaseAddr as u64);
                break;
            }
            ok = Module32NextW(snap, &mut e);
        }
        CloseHandle(snap);
        found
    }
}

/// Runs `start(parameter)` in a new thread of `process` and waits for it; its exit code.
unsafe fn run_remote(process: HANDLE, start: u64, parameter: *const std::ffi::c_void, what: &str) -> u32 {
    let routine: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 = std::mem::transmute(start);
    let thread = CreateRemoteThread(process, std::ptr::null(), 0, Some(routine), parameter, 0, std::ptr::null_mut());
    if thread.is_null() {
        fail(&format!("cannot start {what} in the game"));
    }
    WaitForSingleObject(thread, INFINITE);
    let mut code = 0u32;
    GetExitCodeThread(thread, &mut code);
    CloseHandle(thread);
    code
}

/// The offset of an export from its module's base, read from the file mapped without running it.
fn export_offset(dll: &Path, name: &str) -> Option<u64> {
    let path = wide(dll.as_os_str());
    let cname = format!("{name}\0");
    // SAFETY: mapped without resolving its imports nor running DllMain (which would open the
    // game's log here)
    unsafe {
        let local = LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), DONT_RESOLVE_DLL_REFERENCES);
        if local.is_null() {
            return None;
        }
        let f = GetProcAddress(local, cname.as_ptr());
        let offset = f.map(|f| f as u64 - local as u64);
        FreeLibrary(local);
        offset
    }
}

fn main() {
    println!();
    println!("StellarStellaris loader {} (Rust)", env!("CARGO_PKG_VERSION"));
    println!("This program loads new code into the running Stellaris. It may have unpredictable side");
    println!("effects and is not tested against multiplayer. Stellaris is a trademark of Paradox");
    println!("Interactive, who have no relationship with this software. To undo it, restart Stellaris.");
    println!();

    let dll: PathBuf = std::env::args_os().nth(1).map(PathBuf::from).unwrap_or_else(|| {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(PAYLOAD))).unwrap_or_else(|| PathBuf::from(PAYLOAD))
    });
    let dll = std::fs::canonicalize(&dll).unwrap_or_else(|_| {
        eprintln!("{} not found", dll.display());
        std::process::exit(1);
    });
    // canonicalize gives \\?\C:\...; LoadLibrary takes it, but the plain form reads better
    let dll = PathBuf::from(dll.to_string_lossy().trim_start_matches(r"\\?\").to_string());
    let dll_name = dll.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| PAYLOAD.into());

    let pid = loop {
        match find_pid("stellaris.exe") {
            Some(p) => break p,
            None => {
                println!("Stellaris is not running; start it and I check again in 1s (Ctrl+C to cancel)");
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    };
    println!("stellaris.exe: process {pid}");
    if module_base(pid, &dll_name).is_some() {
        println!("{dll_name} is already loaded in this game, nothing to do. Restart Stellaris to load it again.");
        std::process::exit(1);
    }

    // SAFETY: Win32 calls on the game's process with checked results
    unsafe {
        let process = OpenProcess(PROCESS_ALL_ACCESS, 0, pid);
        if process.is_null() {
            fail("cannot open the game's process");
        }
        let path = wide(dll.as_os_str());
        let bytes = path.len() * 2;
        let remote = VirtualAllocEx(process, std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        if remote.is_null() {
            fail("cannot allocate in the game");
        }
        if WriteProcessMemory(process, remote, path.as_ptr().cast(), bytes, std::ptr::null_mut()) == 0 {
            fail("cannot write the DLL's path into the game");
        }
        // kernel32 is at the same address in every process of a boot
        let kernel32 = GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr());
        let load_library = GetProcAddress(kernel32, c"LoadLibraryW".as_ptr().cast()).unwrap_or_else(|| fail("no LoadLibraryW"));
        run_remote(process, load_library as u64, remote, "LoadLibraryW");
        VirtualFreeEx(process, remote, 0, MEM_RELEASE);

        let base = module_base(pid, &dll_name).unwrap_or_else(|| fail("the game did not load the DLL"));
        let offset = export_offset(&dll, "stellar_start").unwrap_or_else(|| fail("the DLL has no stellar_start"));
        println!("{dll_name} loaded at {base:#x}; stellar_start at {:#x}", base + offset);
        let code = run_remote(process, base + offset, std::ptr::null(), "stellar_start");
        CloseHandle(process);
        println!("stellar_start returned {code} (0: started, 1: already started)");
    }
    println!("Done. Check the log (Documents\\Paradox Interactive\\Stellaris\\logs\\stellarstellaris-debug.log).");
}

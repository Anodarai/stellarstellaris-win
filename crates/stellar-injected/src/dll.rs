//! The DLL's entry points (was src/dll/dllmain.cpp and the start of src/dll/lua.cpp).
//!
//! `DllMain` (process attach) opens the log and writes the git hash and the game's module, as the
//! C++ did; it starts nothing. `stellar_start`, called by the proxy's thread once the DLL is
//! loaded (or by stellar-loader in a remote thread), starts the init thread once per process and
//! returns. The init thread runs `features::start` and then the heartbeat every second, forever.

use crate::{features, heartbeat, log, process, settings};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::HINSTANCE;
use windows_sys::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

#[no_mangle]
pub extern "system" fn DllMain(instance: HINSTANCE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: our own module handle
        unsafe { DisableThreadLibraryCalls(instance) };
        let _ = std::panic::catch_unwind(|| {
            log::open(&log::default_path());
            log!("StellarStellaris initialization git hash - {}", crate::GIT_HASH);
            match process::main_module() {
                Some((base, _)) => log!("Base module: {:#x}", base),
                None => log!("Base module: unknown"),
            }
        });
    }
    1
}

static STARTED: AtomicBool = AtomicBool::new(false);

/// Starts the init thread; 0, or 1 when it was started already in this process (a second
/// loader run must not start a second copy of everything).
#[no_mangle]
pub extern "system" fn stellar_start(_parameter: *mut c_void) -> u32 {
    if STARTED.swap(true, Ordering::SeqCst) {
        log!("stellar_start: already started in this process, ignored");
        return 1;
    }
    match std::thread::Builder::new().name("stellar-init".into()).spawn(init_thread) {
        Ok(_) => 0,
        Err(e) => {
            log!("stellar_start: cannot start the init thread: {e}");
            2
        }
    }
}

fn init_thread() {
    if let Some((_, path)) = process::this_module() {
        if let Some(dir) = path.parent() {
            settings::set_dir(dir);
        }
        log!("stellar-injected {} (Rust) at {}, init thread {}", crate::GIT_HASH, path.display(), process::thread_id());
    }
    if std::panic::catch_unwind(features::start).is_err() {
        log!("init: the features' start failed (the panic is above); the heartbeat goes on");
    }
    let mut count = 0u64;
    loop {
        count += 1;
        heartbeat::beat(count);
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

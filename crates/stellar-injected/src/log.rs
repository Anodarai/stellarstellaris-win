//! The debug log (was src/util/logging.cpp and stellar.log).
//!
//! In the game: `%USERPROFILE%\Documents\Paradox Interactive\Stellaris\logs\stellarstellaris-debug.log`,
//! emptied when the DLL is loaded. Every line is `[YYYY-MM-DDTHH:MM:SS.mmm] (pid) text`, local time,
//! as the C++ CLog wrote it, flushed at once (the game may die at any moment). Any thread may log.
//! Outside the game (the tools, the tests) the lines go to stderr unless a file is opened.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static SINK: Mutex<Option<File>> = Mutex::new(None);

/// The log file of the user (`None` without `USERPROFILE`).
pub fn default_path() -> PathBuf {
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    profile.join("Documents\\Paradox Interactive\\Stellaris\\logs\\stellarstellaris-debug.log")
}

/// Opens (empties) the log file; later lines go there. False if it cannot be created.
pub fn open(path: &Path) -> bool {
    match File::create(path) {
        Ok(f) => {
            *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
            true
        }
        Err(_) => false,
    }
}

#[cfg(windows)]
fn timestamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime fills the structure
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{}.{:03}", d.as_secs(), d.subsec_millis())
}

/// Writes one line.
pub fn line(text: &str) {
    let stamped = format!("[{}] ({}) {}\n", timestamp(), std::process::id(), text);
    let mut sink = SINK.lock().unwrap_or_else(|e| e.into_inner());
    match sink.as_mut() {
        Some(f) => {
            let _ = f.write_all(stamped.as_bytes());
            let _ = f.flush();
        }
        None => eprint!("{stamped}"),
    }
}

/// `log!("game: {} ...", x)`: one line in the log.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::line(&format!($($arg)*)) };
}

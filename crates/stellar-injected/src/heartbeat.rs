//! The heartbeat: functions the init thread calls every second, with the count (1, 2, ...), after
//! the features started (was `stellar.heartbeat`). A heartbeat that panics is logged and removed.

use crate::log;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

type Beat = Box<dyn FnMut(u64) + Send>;

static BEATS: Mutex<Vec<(String, Beat)>> = Mutex::new(Vec::new());

pub fn register(name: &str, f: impl FnMut(u64) + Send + 'static) {
    BEATS.lock().unwrap_or_else(|e| e.into_inner()).push((name.to_string(), Box::new(f)));
}

/// One beat: every registered function.
pub fn beat(count: u64) {
    let mut beats = BEATS.lock().unwrap_or_else(|e| e.into_inner());
    let mut i = 0;
    while i < beats.len() {
        let f = &mut beats[i].1;
        if catch_unwind(AssertUnwindSafe(|| f(count))).is_ok() {
            i += 1;
        } else {
            let (name, _) = beats.remove(i);
            log!("heartbeat {name} failed and is removed");
        }
    }
}

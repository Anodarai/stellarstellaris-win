//! The engine's parts ported from `sim/lua/engine` to Rust, each registered with the switch
//! (`crate::port`, docs/rust_port.md section 5). One module per ported Lua module or part; add its
//! `register` call to [`register`].

pub mod countdown;
pub mod high_water_mark;
pub mod script;
pub mod scriptstate;
pub mod yearly_cleanup;

/// Every ported part, registered.
pub fn register(r: &mut crate::port::Registry) {
    countdown::register(r);
    high_water_mark::register(r);
    scriptstate::register(r);
    yearly_cleanup::register(r);
}

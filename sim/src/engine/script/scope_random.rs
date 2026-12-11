//! `engine.script.scope_random`: the random state every event scope carries (CEventScope +0x68
//! position, +0x6c seed: a CNoiseRandom; the save writes it as `random = { <seed> <position> }`).
//! The script's own draws (random, random_list, random_* iterators, a delayed event's random days,
//! the scopes of an event fired by an effect) come from it, never from the game's synchronized
//! generator (GOG 4.5.2, docs/script_creation.md "Scope random"):
//!
//! ```text
//!   H(x)          noise32(x, 0x5EA6BA9F): CEventScope::Init(x), the position of a scope made from x
//!   new(x)        { pos = H(x), seed = 0 } (CEventScope(int), ctor 0x3912e0 -> Init)
//!   default()     new(0) (the default ctor 0x391210 calls Init(0))
//!   draw(r)       noise32(pos, seed) & 0x7FFFFFFF, pos + 1 (the inlined draw of CRandomEffect,
//!                 CRandomListEffect::SRandomListImplDelegate::GetRandom, CFireEventEffect, ...)
//!   int64(r)      CNoiseRandom::GetInt64: ((noise(p) & 0x7FFFFFFF) << 32) + noise(p + 1), p + 2
//!   copy(r)       a scope made from another (CEventScope::Copy, CEventTarget::GetScope) starts
//!                 from its state; its own draws do not advance the other's
//! ```
//!
//! The Lua side keeps a state as a table `{ pos =, seed = }` (on the ctx, `ctx.rng`, and on queued
//! events), changed in place by a draw; this module is served to it as `engine.script.scope_random`
//! (`package.preload`) and keeps the Lua module's functions and signatures. Rust callers use
//! [`Sr`] and [`noise32`].

use mlua::{Lua, MultiValue, Table, Value};

const TWO32: f64 = 4294967296.0;
const TWO31: f64 = 2147483648.0;
/// 0x5EA6BA9F
pub const SALT: u32 = 1587985055;

/// The noise of draw `position` for `seed`, all 32 bits (`engine.newgame.rng.noise32`).
#[inline]
pub fn noise32(position: u32, seed: u32) -> u32 {
    let x = crate::rng::noise_raw(position, seed);
    x ^ (x >> 8)
}

/// Lua's `x % 2^32` of a number (an id; a negative one wraps), as a u32.
#[inline]
pub fn u32_of(x: f64) -> u32 {
    lua_mod(x, TWO32) as u32
}

/// Lua's `a % b` on doubles: `a - floor(a / b) * b`.
#[inline]
pub fn lua_mod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

/// `H(x)`: the position of a scope made from x.
#[inline]
pub fn h(x: f64) -> u32 {
    noise32(u32_of(x), SALT)
}

/// A scope's random state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sr {
    pub pos: u32,
    pub seed: u32,
}

impl Sr {
    pub fn new(x: f64) -> Sr {
        Sr { pos: h(x), seed: 0 }
    }

    pub fn default_state() -> Sr {
        Sr { pos: h(0.0), seed: 0 }
    }

    /// One draw (31 bits), the position moved on.
    pub fn draw(&mut self) -> u32 {
        let v = noise32(self.pos, self.seed) & 0x7FFF_FFFF;
        self.pos = self.pos.wrapping_add(1);
        v
    }

    /// The value the next draw would give, without drawing.
    pub fn peek(&self) -> u32 {
        noise32(self.pos, self.seed) & 0x7FFF_FFFF
    }

    /// `GetInt64() % m`, exact in doubles (the 63-bit value itself is not): the Lua's arithmetic.
    pub fn int64_mod(&mut self, m: f64) -> f64 {
        let a = (noise32(self.pos, self.seed) & 0x7FFF_FFFF) as f64;
        let b = noise32(self.pos.wrapping_add(1), self.seed) as f64;
        self.pos = self.pos.wrapping_add(2);
        lua_mod(lua_mod(a, m) * lua_mod(TWO32, m) + b, m)
    }

    /// The position as the game's int32 (cdq; idiv: a position at or above 2^31 is negative).
    pub fn signed_pos(&self) -> f64 {
        if self.pos as f64 >= TWO31 {
            self.pos as f64 - TWO32
        } else {
            self.pos as f64
        }
    }

    /// The state of a Lua table `{ pos, seed }` (fields read as numbers; a missing one an error,
    /// as the Lua's arithmetic on nil).
    pub fn read(t: &Table) -> mlua::Result<Sr> {
        Ok(Sr { pos: field_u32(t, "pos")?, seed: field_u32(t, "seed")? })
    }

    /// Writes the position back into the Lua table (a draw changes only it).
    pub fn write_pos(&self, t: &Table) -> mlua::Result<()> {
        t.raw_set("pos", self.pos as f64)
    }

    /// A new Lua table `{ pos, seed }`.
    pub fn table(&self, lua: &Lua) -> mlua::Result<Table> {
        let t = lua.create_table_with_capacity(0, 2)?;
        t.raw_set("pos", self.pos as f64)?;
        t.raw_set("seed", self.seed as f64)?;
        Ok(t)
    }
}

fn field_u32(t: &Table, k: &str) -> mlua::Result<u32> {
    let v: Value = t.raw_get(k)?;
    Ok(u32_of(arith(&v, k)?))
}

/// A number as Lua's arithmetic takes it (a text that reads as one), else the Lua's error.
fn arith(v: &Value, what: &str) -> mlua::Result<f64> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Integer(i) => Ok(*i as f64),
        Value::String(s) => crate::world::lua_tonumber(&s.as_bytes())
            .ok_or_else(|| mlua::Error::RuntimeError(format!("attempt to perform arithmetic on field '{what}' (a string value)"))),
        other => Err(mlua::Error::RuntimeError(format!("attempt to perform arithmetic on field '{what}' (a {} value)", other.type_name()))),
    }
}

fn tonumber(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        Value::String(s) => crate::world::lua_tonumber(&s.as_bytes()),
        _ => None,
    }
}

fn arg(args: &MultiValue, i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

fn table_arg(args: &MultiValue, i: usize, f: &str) -> mlua::Result<Table> {
    match arg(args, i) {
        Value::Table(t) => Ok(t),
        other => Err(mlua::Error::RuntimeError(format!("scope_random.{f}: attempt to index a {} value", other.type_name()))),
    }
}

/// The Lua module (`engine.script.scope_random`).
pub fn module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set("H", lua.create_function(|_, x: Value| Ok(h(arith(&x, "x")?) as f64))?)?;
    m.set("new", lua.create_function(|lua, x: Value| Sr::new(arith(&x, "x")?).table(lua))?)?;
    m.set("default", lua.create_function(|lua, ()| Sr::default_state().table(lua))?)?;
    // a state written in a save: `random = { <seed> <position> }` (CEventScope::WriteMembers writes
    // +0x6c then +0x68)
    m.set(
        "from_save",
        lua.create_function(|lua, (seed, pos): (Value, Value)| {
            let s = Sr { pos: u32_of(tonumber(&pos).unwrap_or(0.0)), seed: u32_of(tonumber(&seed).unwrap_or(0.0)) };
            s.table(lua)
        })?,
    )?;
    m.set(
        "draw",
        lua.create_function(|_, args: MultiValue| {
            let t = table_arg(&args, 0, "draw")?;
            let mut s = Sr::read(&t)?;
            let v = s.draw();
            s.write_pos(&t)?;
            Ok(v as f64)
        })?,
    )?;
    // the value the next draw would give, without drawing (CLockedRandomListEffect reads the
    // position itself; this is the generator's next value, for tests)
    m.set("peek", lua.create_function(|_, args: MultiValue| Ok(Sr::read(&table_arg(&args, 0, "peek")?)?.peek() as f64))?)?;
    m.set(
        "int64_mod",
        lua.create_function(|_, args: MultiValue| {
            let t = table_arg(&args, 0, "int64_mod")?;
            let m = arith(&arg(&args, 1), "m")?;
            let mut s = Sr::read(&t)?;
            let v = s.int64_mod(m);
            s.write_pos(&t)?;
            Ok(v)
        })?,
    )?;
    m.set(
        "copy",
        lua.create_function(|lua, args: MultiValue| {
            let t = table_arg(&args, 0, "copy")?;
            // (the fields as they are: a copy of a copy keeps them)
            let c = lua.create_table_with_capacity(0, 2)?;
            c.raw_set("pos", t.raw_get::<Value>("pos")?)?;
            c.raw_set("seed", t.raw_get::<Value>("seed")?)?;
            Ok(c)
        })?,
    )?;
    m.set("signed_pos", lua.create_function(|_, args: MultiValue| Ok(Sr::read(&table_arg(&args, 0, "signed_pos")?)?.signed_pos()))?)?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    // the Lua's arithmetic, in doubles (engine.newgame.rng.noise32: mul32 by 16-bit halves)
    fn lua_noise32(position: f64, seed: f64) -> f64 {
        const N1: f64 = 0xB529_7A4Du32 as f64;
        const N2: f64 = 0x68E3_1DA4u32 as f64;
        const N3: f64 = 0x1B56_C4E9u32 as f64;
        const N4: f64 = 0x92D6_8CA2u32 as f64;
        fn mul32(a: f64, b: f64) -> f64 {
            let (alo, ahi) = (lua_mod(a, 65536.0), (a - lua_mod(a, 65536.0)) / 65536.0);
            let (blo, bhi) = (lua_mod(b, 65536.0), (b - lua_mod(b, 65536.0)) / 65536.0);
            let mid = lua_mod(alo * bhi + ahi * blo, 65536.0);
            lua_mod(mid * 65536.0 + alo * blo, TWO32)
        }
        let u = |x: f64| lua_mod(x, TWO32);
        let xr = |x: f64, s: u32| (x as u32 ^ (x as u32 >> s)) as f64;
        let xl = |x: f64, s: u32| (x as u32 ^ (x as u32).wrapping_shl(s)) as f64;
        let mut x = u(seed + mul32(u(position), N1));
        x = xr(x, 8);
        x = u(x + N2);
        x = xl(x, 8);
        x = mul32(x, N3);
        x = xr(x, 8);
        x = mul32(x, N4);
        x = xr(x, 8);
        x
    }

    #[test]
    fn noise32_is_the_lua_one() {
        for &(p, s) in &[(0u32, 0u32), (1, 0), (SALT, 0), (0, SALT), (u32::MAX, 7), (123456789, 987654321), (2147483648, 1)] {
            assert_eq!(noise32(p, s) as f64, lua_noise32(p as f64, s as f64), "p {p} s {s}");
        }
        let mut x: u32 = 12345;
        for _ in 0..10000 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let y = x.rotate_left(13) ^ 0x9E37_79B9;
            assert_eq!(noise32(x, y) as f64, lua_noise32(x as f64, y as f64));
        }
    }

    #[test]
    fn draws_and_int64() {
        let mut r = Sr::new(42.0);
        assert_eq!(r.pos, noise32(42, SALT));
        let p = r.peek();
        assert_eq!(r.draw(), p);
        let mut r2 = r;
        let m = 1000.0;
        let v = r2.int64_mod(m);
        assert!((0.0..m).contains(&v));
        assert_eq!(r2.pos, r.pos.wrapping_add(2));
        assert_eq!(Sr::new(-1.0).pos, noise32(u32::MAX, SALT));
        assert_eq!(Sr { pos: 2147483648, seed: 0 }.signed_pos(), -2147483648.0);
    }
}

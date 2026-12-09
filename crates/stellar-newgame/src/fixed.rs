//! The game's fixed point arithmetic as the galaxy generator uses it (`CFixedPoint`: int64, 1.0 =
//! 100000; `sim/lua/engine/newgame/fixed.lua`). Raw values are Lua numbers (`f64`), computed with
//! the same operations as the Lua, so every result is the Lua's bit for bit.

use crate::rng::lua_mod;

pub const ONE: f64 = 100_000.0;

/// Toward zero (`fixed.trunc`).
pub fn trunc(v: f64) -> f64 {
    if v >= 0.0 {
        v.floor()
    } else {
        -(-v).floor()
    }
}

/// `trunc(n / d)` for integers, `d > 0` (`fixed.idiv`).
pub fn idiv(n: f64, d: f64) -> f64 {
    let neg = n < 0.0;
    let n = if neg { -n } else { n };
    let mut q = (n / d).floor();
    if q * d > n {
        q -= 1.0;
    } else if (q + 1.0) * d <= n {
        q += 1.0;
    }
    if neg {
        -q
    } else {
        q
    }
}

pub fn mul(a: f64, b: f64) -> f64 {
    idiv(a * b, ONE)
}

pub fn div(a: f64, b: f64) -> f64 {
    if b < 0.0 {
        idiv(-a * ONE, -b)
    } else {
        idiv(a * ONE, b)
    }
}

/// A number to raw fixed point, to the nearest (`fixed.from`).
pub fn from(v: f64) -> f64 {
    (v * ONE + 0.5).floor()
}

/// The squared distance of two points in units, through fixed point (`fixed.dist2`).
pub fn dist2(ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let (dx, dy) = (from(ax) - from(bx), from(ay) - from(by));
    (mul(dx, dx) + mul(dy, dy)) / ONE
}

/// `CFixedPoint::SafeSqrt` of a value in units (`fixed.sqrt`).
pub fn sqrt(v: f64) -> f64 {
    if v <= 0.0 {
        return 0.0;
    }
    (v.sqrt() * ONE).floor() / ONE
}

fn sinx(x: f64) -> f64 {
    let (mut sum, mut p, mut fact, mut sign) = (0.0, x, 1.0, 1.0);
    let mut n = 2.0;
    while n <= 6.0 {
        sum += sign * idiv(p, fact);
        p = mul(x, mul(x, p));
        sign = -sign;
        fact = fact * (n + 1.0) * n;
        n += 2.0;
    }
    sum
}

const TWO_PI: f64 = 628_319.0;
const PI: f64 = 314_159.0;
const HALF_PI: f64 = 157_080.0;

/// `fixed_int64::sin` (`fixed.sin`).
pub fn sin(a: f64) -> f64 {
    let mut t = lua_mod(a, TWO_PI);
    let mut neg = false;
    if t > PI {
        t -= PI;
        neg = true;
    }
    if t > HALF_PI {
        t = 314_160.0 - t;
    }
    let r = sinx(t);
    if neg {
        -r
    } else {
        r
    }
}

pub fn cos(a: f64) -> f64 {
    sin(a + HALF_PI)
}

/// Clamped to [-500, 500] (raw).
pub fn clamp500(v: f64) -> f64 {
    v.clamp(-50_000_000.0, 50_000_000.0)
}

/// `CCelestialDistance::IsLessThan` for a difference against a distance (raw; `fixed.closer`).
pub fn closer(dx: f64, dy: f64, m: f64, near_threshold: f64) -> bool {
    let near = dx.abs() < near_threshold && dy.abs() < near_threshold;
    let (mut dx, mut dy, mut m) = (dx, dy, m);
    if near {
        if m >= 10.0 * ONE {
            return true;
        }
        dx *= 100.0;
        dy *= 100.0;
        m *= 100.0;
    }
    mul(dx, dx) + mul(dy, dy) < mul(m, m)
}

//! Shared helpers of the tests: a seeded random generator and a minimal script reader.
#![allow(dead_code)]

pub mod minipdx;

/// xorshift64*: deterministic, seedable
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// 1..=n, as math.random(n)
    pub fn int(&mut self, n: i64) -> i64 {
        1 + (self.next_u64() % n as u64) as i64
    }
    /// a..=b, as math.random(a, b)
    pub fn range(&mut self, a: i64, b: i64) -> i64 {
        a + (self.next_u64() % (b - a + 1) as u64) as i64
    }
    /// [0, 1), as math.random()
    pub fn float(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub fn near(a: f64, b: f64, tol: f64) -> bool {
    a == b || (a - b).abs() <= tol * (1.0 + a.abs() + b.abs())
}

#[track_caller]
pub fn eq(a: f64, b: f64, what: &str) {
    assert!(near(a, b, 1e-9), "{}: expected {:.17e}, got {:.17e}", what, b, a);
}

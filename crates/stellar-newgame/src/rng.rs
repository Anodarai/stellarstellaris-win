//! The random number streams of game creation (`sim/lua/engine/newgame/rng.lua`): the galaxy
//! generator's own `CNoiseRandom { position, seed }` (docs/newgame.md, "Seeding").
//!
//! [`Draw`] is what the generator's steps draw through. [`Stream`] is the stream itself; the sim
//! hands the steps the Lua streams instead (`sim/src/newgame.rs`), so that the draws stay in one
//! place while the rest of game creation is Lua.

pub const SEED_SALT: u32 = 1_587_985_055; // 0x5EA6BA9F
const N1: u32 = 0xB529_7A4D;
const N2: u32 = 0x68E3_1DA4;
const N3: u32 = 0x1B56_C4E9;
const N4: u32 = 0x92D6_8CA2;

/// The noise of draw `position` for `seed`, all 32 bits (`rng.noise32`).
pub fn noise32(position: u32, seed: u32) -> u32 {
    let mut x = seed.wrapping_add(position.wrapping_mul(N1));
    x ^= x >> 8;
    x = x.wrapping_add(N2);
    x ^= x << 8;
    x = x.wrapping_mul(N3);
    x ^= x >> 8;
    x = x.wrapping_mul(N4);
    x ^= x >> 8;
    x
}

/// The value of a draw: the low 31 bits (`rng.noise31`).
pub fn noise31(position: u32, seed: u32) -> u32 {
    noise32(position, seed) & 0x7FFF_FFFF
}

/// Draws as the generator's steps make them. Values are Lua numbers (integers in `f64`).
pub trait Draw {
    /// `[0, 2^31)` (`r:int()`).
    fn int(&mut self) -> f64;
    /// `[0, n)`; the game still draws for `n <= 1` (`r:below(n)`).
    fn below(&mut self, n: f64) -> f64 {
        if n <= 1.0 {
            self.int();
            return 0.0;
        }
        lua_mod(self.int(), n)
    }
    /// `CNoiseRandom::GetInt64 % 100000` (`fixed.u(r)`), two positions of the stream.
    fn u(&mut self) -> f64;
}

/// A `CNoiseRandom { position, seed }` (`rng.new`).
#[derive(Clone, Debug)]
pub struct Stream {
    pub position: u32,
    pub seed: u32,
    pub draws: u64,
}

impl Stream {
    pub fn new(position: u32, seed: u32) -> Stream {
        Stream { position, seed, draws: 0 }
    }
    /// The generator's stream for a galaxy seed (`rng.stream`).
    pub fn for_seed(seed: u32) -> Stream {
        Stream::new(noise32(seed, SEED_SALT), 0)
    }
}

impl Draw for Stream {
    fn int(&mut self) -> f64 {
        let v = noise31(self.position, self.seed);
        self.position = self.position.wrapping_add(1);
        self.draws += 1;
        v as f64
    }
    fn u(&mut self) -> f64 {
        let hi = noise31(self.position, self.seed) as u64;
        let lo = noise32(self.position.wrapping_add(1), self.seed) as u64;
        self.position = self.position.wrapping_add(2);
        self.draws += 2;
        (((hi % 100_000) * (4_294_967_296 % 100_000) + lo % 100_000) % 100_000) as f64
    }
}

/// Lua's `a % b` on numbers: `a - floor(a / b) * b`.
pub fn lua_mod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

//! The galaxy's map (`sim/lua/engine/newgame/galaxy.lua`): the parameters and the stars, the
//! nebulas, the systems' neighbours, the start clusters, the empires' home systems and the
//! resource clusters: what `CGalaxyGenerator::GenerateFromRandomScenario` (GOG 0x98bfe0) does
//! before the hyperlanes. docs/newgame.md, section 5.
//!
//! Numbers are Lua numbers (`f64`) computed with the Lua's operations in the Lua's order, and the
//! draws are made in the Lua's order, so the results are the Lua's bit for bit. A system's id is
//! its index in the list.

use std::collections::HashMap;

use crate::fixed::{self, ONE};
use crate::rng::Draw;
use crate::{delaunay, triangle};

/// The setup scenario's fields the steps read (`inputs.scenario`).
#[derive(Clone, Debug, Default)]
pub struct Scenario {
    pub num_stars: f64,
    pub radius: f64,
    pub num_nebulas: f64,
    pub nebula_size: f64,
    pub nebula_min_dist: f64,
    pub cluster_radius: f64,
    pub cluster_distance_from_core: f64,
    /// `cluster_count = { method value max }`
    pub cluster_method: String,
    pub cluster_value: f64,
    pub cluster_max: Option<f64>,
}

/// The spiral arms of a shape (`shape.arms`).
#[derive(Clone, Debug, Default)]
pub struct Arms {
    pub tightness_winding: f64,
    pub width: f64,
    pub fuzz: f64,
    pub seperation: f64,
}

/// The galaxy shape's fields (`inputs.shape`).
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub num_stars_core_perc: f64,
    pub core_radius_perc: f64,
    pub stars_min_dist: f64,
    pub num_arms: f64,
    pub arms: Option<Arms>,
    /// `ring = { width offset }`
    pub ring: Option<(f64, f64)>,
    pub countries_ideal_sq: f64,
    pub countries_min_sq: f64,
}

/// The game's settings the steps read (`inputs.config`).
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub empires: f64,
    pub clustered: bool,
    pub player_locations_random: bool,
}

/// `SGalaxyGenerationParameters` in raw fixed point (`galaxy.parameters`).
#[derive(Clone, Debug, Default)]
pub struct Params {
    pub num_stars: f64,
    pub num_core: f64,
    pub num_disk: f64,
    pub total_rad: f64,
    pub core_rad: f64,
    pub disk_rad: f64,
    pub min_dist: f64,
    pub nebulas: f64,
    pub nebula_radius: f64,
    pub nebula_min_dist: f64,
    pub num_arms: f64,
    /// `arm_rots`, `arm_width`, `fuzz`, `omega`, `arm_rot_offset`, with arms
    pub arms: Option<[f64; 5]>,
    /// `ring_width`, `ring_offset`, with a ring
    pub ring: Option<(f64, f64)>,
    pub humans: f64,
    pub countries: f64,
}

/// The parameters, with the arms' rotation drawn for shapes with arms.
pub fn parameters(sc: &Scenario, shape: &Shape, cfg: &Config, r: &mut dyn Draw) -> Params {
    let f = fixed::from;
    let mut p = Params {
        num_stars: sc.num_stars,
        num_core: fixed::idiv(sc.num_stars * f(shape.num_stars_core_perc), ONE),
        ..Default::default()
    };
    p.num_disk = sc.num_stars - p.num_core;
    p.total_rad = f(sc.radius);
    p.core_rad = fixed::mul(p.total_rad, f(shape.core_radius_perc));
    p.disk_rad = p.total_rad - p.core_rad;
    p.min_dist = f(shape.stars_min_dist);
    p.nebulas = sc.num_nebulas;
    p.nebula_radius = fixed::idiv(f(sc.nebula_size), 2.0);
    p.nebula_min_dist = f(sc.nebula_min_dist);
    p.num_arms = shape.num_arms;
    if shape.num_arms > 0.0 {
        if let Some(a) = &shape.arms {
            let (rots, width, fuzz, omega) = (f(a.tightness_winding), f(a.width), f(a.fuzz), f(a.seperation));
            let offset = 2.0 * fixed::idiv(r.u() * 314_200.0, ONE);
            p.arms = Some([rots, width, fuzz, omega, offset]);
        }
    }
    if let Some((width, offset)) = shape.ring {
        p.ring = Some((fixed::mul(p.total_rad, f(width)), fixed::mul(p.total_rad, f(offset))));
    }
    p.humans = 1.0;
    p.countries = cfg.empires + p.humans;
    p
}

/// What [`stars`] makes.
#[derive(Clone, Debug, Default)]
pub struct Stars {
    /// The systems: x, y in units and the arm (none for -1).
    pub systems: Vec<(f64, f64, Option<f64>)>,
    pub attempts: f64,
    pub failure: Option<String>,
}

/// GenerateStars: the stars at least `stars_min_dist` apart, then the Lloyd relaxation with
/// `dummies` points on a circle at 0.9 x the core radius (`galaxy.stars`).
pub fn stars(p: &Params, r: &mut dyn Draw, dummies: f64, iterations: f64) -> Stars {
    let target = p.num_stars - p.countries.max(p.humans);
    let (mul, div) = (fixed::mul, fixed::div);
    // (rx, ry, x, y, arm)
    let mut stars: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    let cell = p.min_dist / ONE + 1.0;
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut tries = 10_000.0;
    let mut out = Stars::default();
    while (stars.len() as f64) < target {
        out.attempts += 1.0;
        let big_r = if let Some((width, offset)) = p.ring {
            mul(r.u(), width) + offset + p.core_rad
        } else if (stars.len() as f64) < p.num_disk {
            p.core_rad + mul(r.u(), p.disk_rad)
        } else {
            mul(r.u(), p.core_rad)
        };
        let mut arm = -1.0;
        let rad = match p.arms.filter(|_| p.num_arms > 0.0) {
            None if p.num_arms <= 0.0 => {
                let deg = mul(r.u(), 360.0 * ONE);
                div(mul(deg, 314_159.0), 18_000_000.0)
            }
            None => panic!("a shape with arms and no arm parameters"),
            Some([rots, width, fuzz, omega, offset]) => {
                let wind = if p.disk_rad == 0.0 { 0.0 } else { mul(mul(div(big_r, p.disk_rad), rots), p.disk_rad) };
                let w = mul(r.u(), width);
                arm = r.below(p.num_arms);
                let f = 2.0 * mul(r.u(), fuzz) - fuzz;
                div(mul(w + wind + arm * omega + f, 314_159.0), 18_000_000.0) + offset
            }
        };
        let (x, y) = (mul(fixed::cos(rad), big_r), mul(fixed::sin(rad), big_r));
        // the distance test against the stars within the grid's reach (galaxy.lua's grid.near)
        let (qx, qy) = (x / ONE, y / ONE);
        let radius = p.min_dist / ONE + 1.0;
        let n = (radius / cell).ceil() as i64;
        let (cx, cy) = ((qx / cell).floor() as i64, (qy / cell).floor() as i64);
        let r2 = radius * radius;
        let mut close = false;
        'cells: for i in cx - n..=cx + n {
            for j in cy - n..=cy + n {
                if let Some(c) = grid.get(&(i, j)) {
                    for &k in c {
                        let s = &stars[k];
                        let (dx, dy) = (s.2 - qx, s.3 - qy);
                        if dx * dx + dy * dy <= r2 && fixed::closer(x - s.0, y - s.1, p.min_dist, ONE) {
                            close = true;
                            break 'cells;
                        }
                    }
                }
            }
        }
        if close {
            if tries < 1.0 {
                out.failure = Some(format!("stars_min_dist: {} of {} stars", stars.len(), lua_int(target)));
                break;
            }
            tries -= 1.0;
        } else {
            let (rx, ry) = (fixed::clamp500(x), fixed::clamp500(y));
            let (sx, sy) = (rx / ONE, ry / ONE);
            grid.entry(((sx / cell).floor() as i64, (sy / cell).floor() as i64)).or_default().push(stars.len());
            stars.push((rx, ry, sx, sy, arm));
            tries = 10_000.0;
        }
    }
    // the relaxation: points in 0.01 units, the dummies on a circle at 0.9 core radius
    let mut xs: Vec<f64> = stars.iter().map(|s| fixed::trunc(s.0 / 1000.0)).collect();
    let mut ys: Vec<f64> = stars.iter().map(|s| fixed::trunc(s.1 / 1000.0)).collect();
    if dummies > 0.0 {
        let step = fixed::idiv(62_831_800_000.0, dummies * ONE);
        let mut k = 0.0;
        while k <= dummies - 1.0 {
            let a = k * step;
            let vx = mul(mul(mul(fixed::cos(a), p.core_rad), 90_000.0), 100.0 * ONE);
            let vy = mul(mul(mul(fixed::sin(a), p.core_rad), 90_000.0), 100.0 * ONE);
            xs.push(fixed::trunc(vx / ONE));
            ys.push(fixed::trunc(vy / ONE));
            k += 1.0;
        }
    }
    let mut it = 1.0;
    while it <= iterations {
        let t = delaunay::triangulate(&xs, &ys);
        let (nx, ny) = delaunay::relax(&xs, &ys, &t, -50_000.0, 50_000.0);
        xs = nx;
        ys = ny;
        it += 1.0;
    }
    out.systems = stars
        .iter()
        .enumerate()
        .map(|(i, s)| (fixed::trunc(xs[i]) / 100.0, fixed::trunc(ys[i]) / 100.0, if s.4 >= 0.0 { Some(s.4) } else { None }))
        .collect();
    out
}

/// `%d` of a Lua number.
pub fn lua_int(v: f64) -> i64 {
    v as i64
}

/// The galaxy's radius: the farthest system from the centre (`galaxy.radius`).
pub fn radius(xy: &[(f64, f64)]) -> f64 {
    let mut far: f64 = 0.0;
    for &(x, y) in xy {
        far = far.max(x * x + y * y);
    }
    far.sqrt()
}

/// GenerateGalacticMap: each system's neighbours, in Triangle's edge order (`galaxy.galactic_map`;
/// no draws). `xy` are the systems in units.
pub fn galactic_map(xy: &[(f64, f64)], core_radius: f64) -> Vec<Vec<usize>> {
    let n = xy.len();
    let (mut minr2, mut maxr2) = (f64::INFINITY, 0.0f64);
    let mut xs: Vec<f64> = Vec::with_capacity(n + 128);
    let mut ys: Vec<f64> = Vec::with_capacity(n + 128);
    for &(x, y) in xy {
        xs.push(fixed::trunc(x));
        ys.push(fixed::trunc(y));
        let r2 = x * x + y * y;
        minr2 = minr2.min(r2);
        maxr2 = maxr2.max(r2);
    }
    let mut rings = vec![maxr2.sqrt() * 1.414];
    if core_radius > 0.0 {
        rings.push(minr2.sqrt() * 0.5);
    }
    for big_r in rings {
        for k in 0..64 {
            let a = fixed::idiv(k as f64 * 628_400.0, 64.0);
            xs.push(fixed::trunc(big_r * fixed::cos(a) / ONE));
            ys.push(fixed::trunc(-big_r * fixed::sin(a) / ONE));
        }
    }
    let mut neighbors = vec![Vec::new(); n];
    for (a, b) in triangle::edges(&xs, &ys) {
        if a <= n && b <= n {
            let ((ax, ay), (bx, by)) = (xy[a - 1], xy[b - 1]);
            let (mx, my) = ((ax + bx) / 2.0, (ay + by) / 2.0);
            let m2 = mx * mx + my * my;
            if core_radius <= 0.0 || (m2 > minr2 && m2 < maxr2) {
                neighbors[a - 1].push(b - 1);
                neighbors[b - 1].push(a - 1);
            }
        }
    }
    neighbors
}

/// A nebula (`game.nebulas[i]`): centred on system `centre`, its systems in order.
#[derive(Clone, Debug)]
pub struct Nebula<N> {
    pub centre: usize,
    pub radius: f64,
    pub systems: Vec<usize>,
    pub name: N,
}

/// GenerateNebula (`galaxy.nebulas`). `raw` are the systems' raw positions, `in_nebula` whether a
/// system is in one already; `take_name` is called for each nebula made, before its systems.
pub fn nebulas<N>(
    p: &Params,
    raw: &[(f64, f64)],
    in_nebula: &mut [bool],
    r: &mut dyn Draw,
    take_name: &mut dyn FnMut(usize) -> N,
) -> Vec<Nebula<N>> {
    let mut out: Vec<Nebula<N>> = Vec::new();
    if p.nebulas <= 0.0 || raw.is_empty() {
        return out;
    }
    let mut tries = 10_000.0;
    while (out.len() as f64) < p.nebulas {
        let s = r.below(raw.len() as f64) as usize;
        let (sx, sy) = raw[s];
        let ok = !out.iter().any(|n| {
            let (nx, ny) = raw[n.centre];
            fixed::closer(sx - nx, sy - ny, p.nebula_min_dist, ONE)
        });
        if tries < 1.0 {
            return out;
        }
        if ok {
            let name = take_name(out.len());
            let mut systems = Vec::new();
            for (t, &(tx, ty)) in raw.iter().enumerate() {
                if !in_nebula[t] && fixed::closer(sx - tx, sy - ty, p.nebula_radius, 10_000.0) {
                    systems.push(t);
                    in_nebula[t] = true;
                }
            }
            out.push(Nebula { centre: s, radius: p.nebula_radius / ONE, systems, name });
            tries = 10_000.0;
        } else {
            tries -= 1.0;
        }
    }
    out
}

/// A start cluster (`game.clusters[i]`).
#[derive(Clone, Debug)]
pub struct Cluster {
    pub id: String,
    pub rx: f64,
    pub ry: f64,
    pub radius: f64,
    pub objects: Vec<usize>,
}

/// CreateEmpireStartClusters (`galaxy.clusters`; no draws). `raw` are the systems' raw positions.
pub fn clusters(sc: &Scenario, p: &Params, raw: &[(f64, f64)]) -> Vec<Cluster> {
    let mut out = Vec::new();
    if sc.cluster_radius <= 0.0 {
        return out;
    }
    let big_n = p.countries;
    let mut n = 0.0;
    if sc.cluster_method == "one_every_x_empire" {
        n = ((big_n - 1.0 + sc.cluster_value) / sc.cluster_value.max(1.0)).floor();
    } else if sc.cluster_method == "constant" {
        n = sc.cluster_value;
    }
    if let Some(max) = sc.cluster_max {
        if max != -1.0 && max > 0.0 {
            n = n.min(max);
        }
    }
    let n = n.max(1.0);
    let step = fixed::div(628_400.0, n * ONE);
    let dist = fixed::from(sc.cluster_distance_from_core);
    let radius = fixed::from(sc.cluster_radius);
    let mut i = 0.0;
    while i <= n - 1.0 {
        let a = i * step;
        let (cx, cy) = (fixed::mul(dist, fixed::cos(a)), fixed::mul(dist, -fixed::sin(a)));
        let mut c = Cluster { id: format!("start_cluster_{}", lua_int(i)), rx: cx, ry: cy, radius: sc.cluster_radius, objects: Vec::new() };
        for (s, &(sx, sy)) in raw.iter().enumerate() {
            let (dx, dy) = (sx - cx, sy - cy);
            if fixed::mul(dx, dx) + fixed::mul(dy, dy) < fixed::mul(radius, radius) {
                c.objects.push(s);
            }
        }
        out.push(c);
        i += 1.0;
    }
    out
}

fn dist2(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    dx * dx + dy * dy
}

/// PlaceEmpires: the empires' home systems (`galaxy.place_empires`). `xy` are the systems in units.
pub fn place_empires(cfg: &Config, shape: &Shape, p: &Params, clusters: &[Vec<usize>], xy: &[(f64, f64)], r: &mut dyn Draw) -> Vec<usize> {
    let big_n = p.countries;
    let mut homes: Vec<usize> = Vec::new();
    let mut taken = vec![false; xy.len()];
    let (ideal, minsq) = (shape.countries_ideal_sq, shape.countries_min_sq);
    if cfg.clustered && !cfg.player_locations_random && !clusters.is_empty() {
        let nc = clusters.len() as f64;
        for (ci, objects) in clusters.iter().enumerate() {
            let k = ((big_n + (ci + 1) as f64 - 1.0) / nc).floor();
            let mut d: HashMap<usize, f64> = HashMap::new();
            let mut placed = 0.0;
            while placed < k {
                placed += 1.0;
                let mut best: Option<usize> = None;
                let mut bestv = 0.0;
                for &sid in objects {
                    if !taken[sid] {
                        let dv = d.get(&sid).copied().unwrap_or(-1.0);
                        if dv < 0.0 || dv >= minsq {
                            let v = (ideal - dv).abs();
                            if best.is_none() || v < bestv {
                                best = Some(sid);
                                bestv = v;
                            }
                        }
                    }
                }
                if best.is_none() {
                    best = objects.iter().copied().find(|&sid| !taken[sid]);
                }
                if let Some(b) = best {
                    taken[b] = true;
                    homes.push(b);
                    for &sid in objects {
                        let dd = dist2(xy[sid], xy[b]);
                        match d.get(&sid) {
                            Some(&old) if old >= 0.0 && dd >= old => {}
                            _ => {
                                d.insert(sid, dd);
                            }
                        }
                    }
                }
            }
        }
        let n = homes.len();
        for i in 1..n {
            let j = i + r.below((n - i + 1) as f64) as usize;
            homes.swap(i - 1, j - 1);
        }
        for i in (2..=n).rev() {
            let j = r.below(i as f64) as usize + 1;
            homes.swap(i - 1, j - 1);
        }
    } else {
        // `for _ = 1, N`: floor(N) rounds
        let mut e = 1.0;
        while e <= big_n {
            e += 1.0;
            for _ in 0..1000 {
                let s = r.below(xy.len() as f64) as usize;
                let mut ok = !taken[s];
                if ok {
                    ok = !homes.iter().any(|&h| dist2(xy[h], xy[s]).sqrt() <= 75.0);
                }
                if ok {
                    taken[s] = true;
                    homes.push(s);
                    break;
                }
            }
        }
    }
    homes
}

/// CreateResouceClusters: six slices around the centre; the systems of each, in order, as
/// `(system, "resource_cluster_<k>")` (`galaxy.resource_clusters`).
pub fn resource_clusters(xy: &[(f64, f64)], r: &mut dyn Draw) -> Vec<(usize, String)> {
    let mut order = [0, 1, 2, 3, 4, 5];
    for i in 1..=6usize {
        let j = i + r.below((6 - i + 1) as f64) as usize;
        order.swap(i - 1, j - 1);
    }
    let off = fixed::mul(628_400.0, r.u());
    let slice = fixed::idiv(628_400.0, 6.0);
    let mut out = Vec::new();
    for i in 0..6 {
        let fi = i as f64;
        let a0 = fi * slice + off;
        let a1 = if i == 5 { off + 628_400.0 } else { (fi + 1.0) * slice + off };
        let id = format!("resource_cluster_{}", order[i]);
        for (s, &(x, y)) in xy.iter().enumerate() {
            let mut a = (y.atan2(x) * ONE).floor() - 157_100.0;
            while a < a0 {
                a += 628_400.0;
            }
            while a >= a0 + 628_400.0 {
                a -= 628_400.0;
            }
            if a >= a0 && a < a1 {
                out.push((s, id.clone()));
            }
        }
    }
    out
}

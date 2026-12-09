//! The Delaunay triangulation and the Voronoi cells the galaxy generator takes from Triangle
//! (Shewchuk's, `triangulate` 0x1b7da40, compiled with float coordinates; CPdxTriangulate): for
//! the one Lloyd relaxation of the stars (GenerateStars) and the systems' neighbours
//! (CGameState::GenerateGalacticMap). Bowyer-Watson in doubles: the same triangulation up to ties
//! of cocircular points and float rounding, not Triangle's bits. Port of
//! `sim/lua/engine/newgame/delaunay.lua`.
//!
//! One difference from the Lua: when a point is inserted, the Lua makes the new triangles in
//! `pairs()` order over a hash of the cavity's edges, which LuaJIT leaves unspecified. This port
//! makes them in the order the edges were first seen. The triangles are the same. A triangle's
//! corners may start at another corner, though, and its circumcentre is then computed with the
//! terms summed in another order, so it could differ in the last bits. `tests/oracle.rs` found
//! no such case: the same edges and triangles, and every relaxed point bit for bit, on all 30
//! point sets (5,999 points).

/// A triangle: its corners (1-based indices into the points; the super triangle's are n+1..n+3)
/// and its circumcircle.
#[derive(Clone, Copy, Debug)]
pub struct Tri {
    pub v: [usize; 3],
    pub cx: f64,
    pub cy: f64,
    pub r2: f64,
}

/// A triangulation of the points 1..n.
pub struct Triangulation {
    /// The triangles between the points (none of the super triangle's corners).
    pub tris: Vec<Tri>,
    /// Every triangle, with those on the super triangle.
    pub all: Vec<Tri>,
    pub n: usize,
}

fn circum(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64) -> Option<(f64, f64, f64)> {
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d == 0.0 {
        return None;
    }
    let (a2, b2, c2) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
    let ux = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let uy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    let (dx, dy) = (ax - ux, ay - uy);
    Some((ux, uy, dx * dx + dy * dy))
}

/// The triangulation of the points (`xs[i]`, `ys[i]`), with a super triangle around them
/// (`delaunay.triangulate(xs, ys)`).
pub fn triangulate(xs: &[f64], ys: &[f64]) -> Triangulation {
    let n = xs.len();
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for i in 0..n {
        minx = minx.min(xs[i]);
        maxx = maxx.max(xs[i]);
        miny = miny.min(ys[i]);
        maxy = maxy.max(ys[i]);
    }
    let span = (maxx - minx).max(maxy - miny).max(1.0) * 20.0;
    let (mx, my) = ((minx + maxx) / 2.0, (miny + maxy) / 2.0);
    let mut px: Vec<f64> = xs.to_vec();
    let mut py: Vec<f64> = ys.to_vec();
    px.extend([mx - span, mx + span, mx]);
    py.extend([my - span, my - span, my + span]);
    let at = |v: usize| (px[v - 1], py[v - 1]);
    let add = |tris: &mut Vec<Tri>, a: usize, b: usize, c: usize| {
        let ((ax, ay), (bx, by), (cx, cy)) = (at(a), at(b), at(c));
        if let Some((ux, uy, r2)) = circum(ax, ay, bx, by, cx, cy) {
            tris.push(Tri { v: [a, b, c], cx: ux, cy: uy, r2 });
        }
    };
    let mut tris = Vec::new();
    add(&mut tris, n + 1, n + 2, n + 3);
    // the cavity's edges: (a, b) as the first triangle that had it, or None once seen twice
    let mut edges: Vec<((usize, usize), Option<(usize, usize)>)> = Vec::new();
    for i in 1..=n {
        let (x, y) = at(i);
        edges.clear();
        let mut keep = Vec::with_capacity(tris.len());
        for t in tris.drain(..) {
            let (dx, dy) = (x - t.cx, y - t.cy);
            if dx * dx + dy * dy < t.r2 {
                // the cavity: its edges, an edge seen twice is inside it
                for k in 0..3 {
                    let (a, b) = (t.v[k], t.v[(k + 1) % 3]);
                    let key = if a < b { (a, b) } else { (b, a) };
                    match edges.iter_mut().find(|(e, _)| *e == key) {
                        Some((_, slot @ Some(_))) => *slot = None,
                        Some((_, slot)) => *slot = Some((a, b)),
                        None => edges.push((key, Some((a, b)))),
                    }
                }
            } else {
                keep.push(t);
            }
        }
        tris = keep;
        for &(_, e) in &edges {
            if let Some((a, b)) = e {
                add(&mut tris, a, b, i);
            }
        }
    }
    let out = tris.iter().copied().filter(|t| t.v.iter().all(|&v| v <= n)).collect();
    Triangulation { tris: out, all: tris, n }
}

/// The edges between points 1..n, each once, as (lower, higher) in order (`delaunay.edges(t)`).
pub fn edges(t: &Triangulation) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for tri in &t.tris {
        for k in 0..3 {
            let (a, b) = (tri.v[k], tri.v[(k + 1) % 3]);
            out.push(if a > b { (b, a) } else { (a, b) });
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// One Lloyd step (CPdxTriangulate::RelaxPoints 0x1b46440, Jacobi): every point whose Voronoi
/// cell is closed (not on the hull) and inside [lo, hi] on both axes moves to the cell's centroid
/// (CPdxTriangulate::Centroid 0x1b50a10: a fan from the first vertex). Returns the new points
/// (`delaunay.relax(xs, ys, t, lo, hi)`).
pub fn relax(xs: &[f64], ys: &[f64], t: &Triangulation, lo: f64, hi: f64) -> (Vec<f64>, Vec<f64>) {
    let n = t.n;
    let mut around: Vec<Vec<&Tri>> = vec![Vec::new(); n + 1];
    let mut hull = vec![false; n + 1];
    for tri in &t.all {
        let is_super = tri.v.iter().any(|&v| v > n);
        for &v in &tri.v {
            if v <= n {
                if is_super {
                    hull[v] = true;
                } else {
                    around[v].push(tri);
                }
            }
        }
    }
    let (mut nx, mut ny) = (xs.to_vec(), ys.to_vec());
    for i in 1..=n {
        let l = &around[i];
        if hull[i] || l.len() < 3 {
            continue;
        }
        // the cell's vertices (the circumcentres) in order around the point
        let (x, y) = (xs[i - 1], ys[i - 1]);
        let mut cells = Vec::with_capacity(l.len());
        let mut inside = true;
        for tri in l {
            let (cx, cy) = (tri.cx, tri.cy);
            if cx < lo || cx > hi || cy < lo || cy > hi {
                inside = false;
                break;
            }
            cells.push((cx, cy, (cy - y).atan2(cx - x)));
        }
        if !inside {
            continue;
        }
        crate::luasort::sort_by(&mut cells, |a, b| a.2 < b.2).expect("a valid order");
        let (mut sx, mut sy, mut area) = (0.0, 0.0, 0.0);
        let (x0, y0) = (cells[0].0, cells[0].1);
        for k in 1..cells.len() - 1 {
            let (x1, y1) = (cells[k].0, cells[k].1);
            let (x2, y2) = (cells[k + 1].0, cells[k + 1].1);
            let cross = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
            area += cross;
            sx += (x0 + x1 + x2) * cross;
            sy += (y0 + y1 + y2) * cross;
        }
        if area != 0.0 {
            nx[i - 1] = sx / (area * 3.0);
            ny[i - 1] = sy / (area * 3.0);
        }
    }
    (nx, ny)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_with_centre() {
        let xs = [0.0, 10.0, 0.0, 10.0, 5.0];
        let ys = [0.0, 0.0, 10.0, 10.0, 4.0];
        let t = triangulate(&xs, &ys);
        assert_eq!(t.tris.len(), 4);
        assert_eq!(edges(&t).len(), 8);
        let (nx, ny) = relax(&xs, &ys, &t, -100.0, 100.0);
        // only the centre point has a closed cell
        assert_eq!(&nx[..4], &xs[..4]);
        assert!((nx[4] - 5.0).abs() < 1e-9 && ny[4] != 4.0);
    }
}

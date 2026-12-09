//! The Delaunay triangulation of J. R. Shewchuk's Triangle, the way the game runs it
//! (CPdxTriangulate, `triangulate("pczAevnQ")`), for the order of its edges. Port of
//! `sim/lua/engine/newgame/triangle.lua`.
//!
//! The game reads the triangulation's edges in Triangle's own output order (writeedges): the
//! triangles in the order they were made, each one's three edges in turn, an edge written by the
//! triangle with the lower address (or by the only one, on the hull). CGameState::GenerateGalacticMap
//! builds every system's neighbour list (CGalacticObject::_GalacticNeighbors) in that order, and the
//! partitioner draws its candidates from those lists (docs/newgame.md, 5.4 and 5.6), so the order
//! decides the partitions, and through them the hyperlanes. This is Triangle's default algorithm
//! for the switches the game gives: divide and conquer with Dwyer's alternating cuts
//! (divconqdelaunay, alternateaxes, divconqrecurse, mergehulls), the bounding ghost triangles
//! removed (removeghosts), the triangles in allocation order. None is deleted later (no holes,
//! `c` keeps the convex hull), so the order is that of maketriangle.
//!
//! The vertex sort and the medians of Triangle draw random pivots, which only reorder vertices
//! inside the halves that are split again, so for distinct vertices the result does not depend on
//! them. The predicates are evaluated in doubles: exact for the integer coordinates the game gives
//! (the systems' whole units and the rings' truncated points), where the products stay below 2^53.
//!
//! Duplicate points: the first of equal points in the sorted order is kept. The sorts are LuaJIT's
//! (`crate::luasort`), so that is the same point as in the Lua.

const PLUS1: [usize; 3] = [1, 2, 0];
const MINUS1: [usize; 3] = [2, 0, 1];

/// The dummy triangle ("no neighbour"), slot 0 of the pool.
const DUMMY: usize = 0;

/// A triangle: its neighbours, their orientations and its corners (the apex of orientation k is
/// `v[k]`, the origin `v[PLUS1[k]]`, the destination `v[MINUS1[k]]`; 0: none, else a 1-based
/// vertex).
#[derive(Clone)]
struct Tri {
    n: [usize; 3],
    no: [usize; 3],
    v: [usize; 3],
    /// The allocation order (the dummy's -1).
    index: i64,
    dead: bool,
}

struct Mesh<'a> {
    pool: Vec<Tri>,
    x: &'a [f64],
    y: &'a [f64],
}

type Ot = (usize, usize);

impl Mesh<'_> {
    fn make(&mut self) -> usize {
        let index = self.pool.len() as i64 - 1;
        self.pool.push(Tri { n: [DUMMY; 3], no: [0; 3], v: [0; 3], index, dead: false });
        self.pool.len() - 1
    }
    fn org(&self, (t, o): Ot) -> usize {
        self.pool[t].v[PLUS1[o]]
    }
    fn dest(&self, (t, o): Ot) -> usize {
        self.pool[t].v[MINUS1[o]]
    }
    fn apex(&self, (t, o): Ot) -> usize {
        self.pool[t].v[o]
    }
    fn setorg(&mut self, (t, o): Ot, v: usize) {
        self.pool[t].v[PLUS1[o]] = v;
    }
    fn setdest(&mut self, (t, o): Ot, v: usize) {
        self.pool[t].v[MINUS1[o]] = v;
    }
    fn setapex(&mut self, (t, o): Ot, v: usize) {
        self.pool[t].v[o] = v;
    }
    fn sym(&self, (t, o): Ot) -> Ot {
        (self.pool[t].n[o], self.pool[t].no[o])
    }
    fn bond(&mut self, (t1, o1): Ot, (t2, o2): Ot) {
        self.pool[t1].n[o1] = t2;
        self.pool[t1].no[o1] = o2;
        self.pool[t2].n[o2] = t1;
        self.pool[t2].no[o2] = o1;
    }
    fn x(&self, v: usize) -> f64 {
        self.x[v - 1]
    }
    fn y(&self, v: usize) -> f64 {
        self.y[v - 1]
    }
    fn ccw(&self, a: usize, b: usize, c: usize) -> f64 {
        (self.x(a) - self.x(c)) * (self.y(b) - self.y(c)) - (self.y(a) - self.y(c)) * (self.x(b) - self.x(c))
    }
    fn incircle(&self, a: usize, b: usize, c: usize, d: usize) -> f64 {
        let (adx, ady) = (self.x(a) - self.x(d), self.y(a) - self.y(d));
        let (bdx, bdy) = (self.x(b) - self.x(d), self.y(b) - self.y(d));
        let (cdx, cdy) = (self.x(c) - self.x(d), self.y(c) - self.y(d));
        let alift = adx * adx + ady * ady;
        let blift = bdx * bdx + bdy * bdy;
        let clift = cdx * cdx + cdy * cdy;
        alift * (bdx * cdy - cdx * bdy) + blift * (cdx * ady - adx * cdy) + clift * (adx * bdy - bdx * ady)
    }
}

/// Triangle's vertex order on an axis (x then y, or y then x), as the Lua's comparator.
fn less<'a>(x: &'a [f64], y: &'a [f64], axis: usize) -> impl Fn(&usize, &usize) -> bool + 'a {
    move |&a, &b| {
        let (a, b) = (a - 1, b - 1);
        let (p, q) = if axis == 0 { ((x[a], y[a]), (x[b], y[b])) } else { ((y[a], x[a]), (y[b], x[b])) };
        if p.0 != q.0 {
            p.0 < q.0
        } else {
            p.1 < q.1
        }
    }
}

/// `table.sort` with Triangle's order (a comparator on numbers is always a valid order).
fn sort(arr: &mut [usize], x: &[f64], y: &[f64], axis: usize) {
    crate::luasort::sort_by(arr, less(x, y, axis)).expect("a valid order");
}

/// The edges of the triangulation of the points (`xs[i]`, `ys[i]`), in Triangle's output order,
/// as 1-based index pairs (origin, destination), as `triangle.edges(xs, ys)` gives them.
pub fn edges(xs: &[f64], ys: &[f64]) -> Vec<(usize, usize)> {
    let n = xs.len().min(ys.len());
    let mut arr: Vec<usize> = (1..=n).collect();
    sort(&mut arr, xs, ys, 0);
    arr.dedup_by(|b, a| xs[*a - 1] == xs[*b - 1] && ys[*a - 1] == ys[*b - 1]);
    // alternateaxes: a median cut on the axis, the halves cut on the other (subsets of two or
    // three by x)
    fn alternate(arr: &mut [usize], xs: &[f64], ys: &[f64], lo: usize, cnt: usize, axis: usize) {
        let divider = cnt / 2;
        let axis = if cnt <= 3 { 0 } else { axis };
        sort(&mut arr[lo..lo + cnt], xs, ys, axis);
        if cnt - divider >= 2 {
            if divider >= 2 {
                alternate(arr, xs, ys, lo, divider, 1 - axis);
            }
            alternate(arr, xs, ys, lo + divider, cnt - divider, 1 - axis);
        }
    }
    let total = arr.len();
    let divider = total / 2;
    if total - divider >= 2 {
        if divider >= 2 {
            alternate(&mut arr, xs, ys, 0, divider, 1);
        }
        alternate(&mut arr, xs, ys, divider, total - divider, 1);
    }
    let mut m = Mesh { pool: Vec::new(), x: xs, y: ys };
    // the dummy: its neighbours itself, no corners
    m.pool.push(Tri { n: [DUMMY; 3], no: [0; 3], v: [0; 3], index: -1, dead: false });
    let mut out = Vec::new();
    if total < 2 {
        return out;
    }
    let (hl, _) = recurse(&mut m, &arr, 0, total, 0);
    // removeghosts: the bounding triangles (those with no apex) are deleted
    let start = hl;
    let mut dis = hl;
    loop {
        let dead = (dis.0, PLUS1[dis.1]);
        dis = m.sym((dis.0, MINUS1[dis.1]));
        m.pool[dis.0].n[dis.1] = DUMMY;
        m.pool[dis.0].no[dis.1] = 0;
        let next = m.sym(dead);
        m.pool[dead.0].dead = true;
        dis = next;
        if dis == start {
            break;
        }
    }
    // writeedges: the live triangles in allocation order, each edge once
    for t in 1..m.pool.len() {
        if m.pool[t].dead {
            continue;
        }
        for o in 0..3 {
            let s = m.pool[t].n[o];
            if s == DUMMY || m.pool[t].index < m.pool[s].index {
                out.push((m.org((t, o)), m.dest((t, o))));
            }
        }
    }
    out
}

/// divconqrecurse over `arr[lo..lo + cnt]`: (farleft, farright).
fn recurse(m: &mut Mesh, arr: &[usize], lo: usize, cnt: usize, axis: usize) -> (Ot, Ot) {
    if cnt == 2 {
        let (fl, fr) = (m.make(), m.make());
        let (mut flo, mut fro) = ((fl, 0), (fr, 0));
        m.setorg(flo, arr[lo]);
        m.setdest(flo, arr[lo + 1]);
        m.setorg(fro, arr[lo + 1]);
        m.setdest(fro, arr[lo]);
        m.bond(flo, fro);
        flo.1 = MINUS1[flo.1];
        fro.1 = PLUS1[fro.1];
        m.bond(flo, fro);
        flo.1 = MINUS1[flo.1];
        fro.1 = PLUS1[fro.1];
        m.bond(flo, fro);
        // the origin of farleft is the first vertex
        return ((fr, MINUS1[fro.1]), fro);
    }
    if cnt == 3 {
        let (mid, t1, t2, t3) = (m.make(), m.make(), m.make(), m.make());
        let (mut mo, mut o1, mut o2, mut o3) = ((mid, 0), (t1, 0), (t2, 0), (t3, 0));
        let (a, b, c) = (arr[lo], arr[lo + 1], arr[lo + 2]);
        let area = m.ccw(a, b, c);
        if area == 0.0 {
            // three collinear vertices: two edges
            m.setorg(mo, a);
            m.setdest(mo, b);
            m.setorg(o1, b);
            m.setdest(o1, a);
            m.setorg(o2, c);
            m.setdest(o2, b);
            m.setorg(o3, b);
            m.setdest(o3, c);
            m.bond(mo, o1);
            m.bond(o2, o3);
            mo.1 = PLUS1[mo.1];
            o1.1 = MINUS1[o1.1];
            o2.1 = PLUS1[o2.1];
            o3.1 = MINUS1[o3.1];
            m.bond(mo, o3);
            m.bond(o1, o2);
            mo.1 = PLUS1[mo.1];
            o1.1 = MINUS1[o1.1];
            o2.1 = PLUS1[o2.1];
            o3.1 = MINUS1[o3.1];
            m.bond(mo, o1);
            m.bond(o2, o3);
            return (o1, o2);
        }
        m.setorg(mo, a);
        m.setdest(o1, a);
        m.setorg(o3, a);
        if area > 0.0 {
            m.setdest(mo, b);
            m.setorg(o1, b);
            m.setdest(o2, b);
            m.setapex(mo, c);
            m.setorg(o2, c);
            m.setdest(o3, c);
        } else {
            m.setdest(mo, c);
            m.setorg(o1, c);
            m.setdest(o2, c);
            m.setapex(mo, b);
            m.setorg(o2, b);
            m.setdest(o3, b);
        }
        m.bond(mo, o1);
        mo.1 = PLUS1[mo.1];
        m.bond(mo, o2);
        mo.1 = PLUS1[mo.1];
        m.bond(mo, o3);
        o1.1 = MINUS1[o1.1];
        o2.1 = PLUS1[o2.1];
        m.bond(o1, o2);
        o1.1 = MINUS1[o1.1];
        o3.1 = MINUS1[o3.1];
        m.bond(o1, o3);
        o2.1 = PLUS1[o2.1];
        o3.1 = MINUS1[o3.1];
        m.bond(o2, o3);
        if area > 0.0 {
            return (o1, o2);
        }
        return (o1, (o1.0, PLUS1[o1.1]));
    }
    let div = cnt / 2;
    let (fl, il) = recurse(m, arr, lo, div, 1 - axis);
    let (ir, fr) = recurse(m, arr, lo + div, cnt - div, 1 - axis);
    merge(m, fl, il, ir, fr, axis)
}

/// mergehulls: the two triangulations knit together; (farleft, farright).
fn merge(m: &mut Mesh, mut fl: Ot, mut il: Ot, mut ir: Ot, mut fr: Ot, axis: usize) -> (Ot, Ot) {
    let mut ild = m.dest(il);
    let mut ila = m.apex(il);
    let mut iro_ = m.org(ir);
    let mut ira = m.apex(ir);
    if axis == 1 {
        // horizontal cuts: the extremal pointers to the topmost and bottommost vertices
        let mut flp = m.org(fl);
        let mut fla = m.apex(fl);
        while m.y(fla) < m.y(flp) {
            fl.1 = PLUS1[fl.1];
            fl = m.sym(fl);
            flp = fla;
            fla = m.apex(fl);
        }
        let mut c = m.sym(il);
        let mut cv = m.apex(c);
        while m.y(cv) > m.y(ild) {
            il = (c.0, PLUS1[c.1]);
            ila = ild;
            ild = cv;
            c = m.sym(il);
            cv = m.apex(c);
        }
        while m.y(ira) < m.y(iro_) {
            ir.1 = PLUS1[ir.1];
            ir = m.sym(ir);
            iro_ = ira;
            ira = m.apex(ir);
        }
        let mut frp = m.dest(fr);
        c = m.sym(fr);
        cv = m.apex(c);
        while m.y(cv) > m.y(frp) {
            fr = (c.0, PLUS1[c.1]);
            frp = cv;
            c = m.sym(fr);
            cv = m.apex(c);
        }
    }
    // a line tangent to and below both hulls
    loop {
        let mut changed = false;
        if m.ccw(ild, ila, iro_) > 0.0 {
            il.1 = MINUS1[il.1];
            il = m.sym(il);
            ild = ila;
            ila = m.apex(il);
            changed = true;
        }
        if m.ccw(ira, iro_, ild) > 0.0 {
            ir.1 = PLUS1[ir.1];
            ir = m.sym(ir);
            iro_ = ira;
            ira = m.apex(ir);
            changed = true;
        }
        if !changed {
            break;
        }
    }
    let mut lc = m.sym(il);
    let mut rc = m.sym(ir);
    // the bottom bounding triangle
    let bt = m.make();
    let mut b: Ot = (bt, 0);
    m.bond(b, il);
    b.1 = PLUS1[b.1];
    m.bond(b, ir);
    b.1 = PLUS1[b.1];
    m.setorg(b, iro_);
    m.setdest(b, ild);
    if ild == m.org(fl) {
        fl = (b.0, PLUS1[b.1]);
    }
    if iro_ == m.dest(fr) {
        fr = (b.0, MINUS1[b.1]);
    }
    let (mut ll, mut lr) = (ild, iro_);
    let mut ul = m.apex(lc);
    let mut ur = m.apex(rc);
    loop {
        let lfin = ul == 0 || m.ccw(ul, ll, lr) <= 0.0;
        let rfin = ur == 0 || m.ccw(ur, ll, lr) <= 0.0;
        if lfin && rfin {
            // the top bounding triangle
            let nt = m.make();
            let mut no: Ot = (nt, 0);
            m.setorg(no, ll);
            m.setdest(no, lr);
            m.bond(no, b);
            no.1 = PLUS1[no.1];
            m.bond(no, rc);
            no.1 = PLUS1[no.1];
            m.bond(no, lc);
            if axis == 1 {
                let mut flp = m.org(fl);
                let mut frp = m.dest(fr);
                let mut fra = m.apex(fr);
                let mut c = m.sym(fl);
                let mut cv = m.apex(c);
                while cv != 0 && m.x(cv) < m.x(flp) {
                    fl = (c.0, MINUS1[c.1]);
                    flp = cv;
                    c = m.sym(fl);
                    cv = m.apex(c);
                }
                while fra != 0 && m.x(fra) > m.x(frp) {
                    fr.1 = MINUS1[fr.1];
                    fr = m.sym(fr);
                    frp = fra;
                    fra = m.apex(fr);
                }
            }
            return (fl, fr);
        }
        if !lfin {
            // eliminate edges from the left triangulation
            let mut e = m.sym((lc.0, MINUS1[lc.1]));
            let mut na = m.apex(e);
            if na != 0 {
                let mut bad = m.incircle(ll, lr, ul, na) > 0.0;
                while bad {
                    e.1 = PLUS1[e.1];
                    let tc = m.sym(e);
                    e.1 = PLUS1[e.1];
                    let sc = m.sym(e);
                    m.bond(e, tc);
                    m.bond(lc, sc);
                    lc.1 = PLUS1[lc.1];
                    let oc = m.sym(lc);
                    e.1 = MINUS1[e.1];
                    m.bond(e, oc);
                    m.setorg(lc, ll);
                    m.setdest(lc, 0);
                    m.setapex(lc, na);
                    m.setorg(e, 0);
                    m.setdest(e, ul);
                    m.setapex(e, na);
                    ul = na;
                    e = sc;
                    na = m.apex(e);
                    bad = na != 0 && m.incircle(ll, lr, ul, na) > 0.0;
                }
            }
        }
        if !rfin {
            // eliminate edges from the right triangulation
            let mut e = m.sym((rc.0, PLUS1[rc.1]));
            let mut na = m.apex(e);
            if na != 0 {
                let mut bad = m.incircle(ll, lr, ur, na) > 0.0;
                while bad {
                    e.1 = MINUS1[e.1];
                    let tc = m.sym(e);
                    e.1 = MINUS1[e.1];
                    let sc = m.sym(e);
                    m.bond(e, tc);
                    m.bond(rc, sc);
                    rc.1 = MINUS1[rc.1];
                    let oc = m.sym(rc);
                    e.1 = PLUS1[e.1];
                    m.bond(e, oc);
                    m.setorg(rc, 0);
                    m.setdest(rc, lr);
                    m.setapex(rc, na);
                    m.setorg(e, ur);
                    m.setdest(e, 0);
                    m.setapex(e, na);
                    ur = na;
                    e = sc;
                    na = m.apex(e);
                    bad = na != 0 && m.incircle(ll, lr, ur, na) > 0.0;
                }
            }
        }
        // the finished flags are those computed before the eliminations (Triangle's)
        if lfin || (!rfin && m.incircle(ul, ll, lr, ur) > 0.0) {
            // knit with an edge from the lower left to the upper right
            m.bond(b, rc);
            b = (rc.0, MINUS1[rc.1]);
            m.setdest(b, ll);
            lr = ur;
            rc = m.sym(b);
            ur = m.apex(rc);
        } else {
            // knit with an edge from the upper left to the lower right
            m.bond(b, lc);
            b = (lc.0, PLUS1[lc.1]);
            m.setorg(b, lr);
            ll = ul;
            lc = m.sym(b);
            ul = m.apex(lc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square() {
        let e = edges(&[0.0, 1.0, 0.0, 1.0], &[0.0, 0.0, 1.0, 1.0]);
        assert_eq!(e.len(), 5);
    }

    #[test]
    fn few_points() {
        assert!(edges(&[], &[]).is_empty());
        assert!(edges(&[1.0], &[1.0]).is_empty());
        // two points and three collinear ones: compared with the Lua in tests/oracle.rs
        assert_eq!(edges(&[0.0, 1.0, 0.0], &[0.0, 0.0, 1.0]).len(), 3);
    }
}

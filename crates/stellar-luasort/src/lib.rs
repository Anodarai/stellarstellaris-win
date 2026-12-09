//! `table.sort` as LuaJIT does it (lib_table.c: `auxsort`, Lua 5.1's quicksort with the median of
//! three; the simulation's `sim/src/table_sort.lua` is the same algorithm): the same comparisons in
//! the same order, so the same order of the elements, ties and comparators that are not a strict
//! order included. A port that sorts where the Lua did must use this to keep the Lua's order of
//! equal elements. Used by `stellar-graph` and `stellar-newgame`, whose oracles compare with LuaJIT.

/// The comparator broke the sort ("invalid order function for sorting").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidOrder;

/// Sorts `v` as `table.sort(v, less)` does.
pub fn sort_by<T: Clone>(v: &mut [T], mut less: impl FnMut(&T, &T) -> bool) -> Result<(), InvalidOrder> {
    if v.len() > 1 {
        auxsort(v, 1, v.len(), &mut less)?;
    }
    Ok(())
}

/// `table.sort(v)` of numbers (`<`).
pub fn sort_f64(v: &mut [f64]) -> Result<(), InvalidOrder> {
    sort_by(v, |a, b| a < b)
}

/// Lua's 1-based `auxsort(t, l, u)` over `v` (element k at `v[k - 1]`).
fn auxsort<T: Clone>(v: &mut [T], mut l: usize, mut u: usize, less: &mut impl FnMut(&T, &T) -> bool) -> Result<(), InvalidOrder> {
    macro_rules! get {
        ($k:expr) => {
            v[$k - 1].clone()
        };
    }
    macro_rules! set {
        ($k:expr, $x:expr) => {
            v[$k - 1] = $x
        };
    }
    while l < u {
        // sort a[l], a[(l+u)/2] and a[u]
        let (x, y) = (get!(l), get!(u));
        if less(&y, &x) {
            set!(l, y);
            set!(u, x);
        }
        if u - l == 1 {
            break;
        }
        let mut i = (l + u) / 2;
        let (a, b) = (get!(i), get!(l));
        if less(&a, &b) {
            set!(i, b);
            set!(l, a);
        } else {
            let c = get!(u);
            if less(&c, &a) {
                set!(i, c);
                set!(u, a);
            }
        }
        if u - l == 2 {
            break;
        }
        // the pivot to a[u-1]: a[l] <= P == a[u-1] <= a[u], sort from l+1 to u-2
        let p = get!(i);
        let t = get!(u - 1);
        set!(i, t);
        set!(u - 1, p.clone());
        i = l;
        let mut j = u - 1;
        loop {
            i += 1;
            let mut ai = get!(i);
            while less(&ai, &p) {
                if i >= u {
                    return Err(InvalidOrder);
                }
                i += 1;
                ai = get!(i);
            }
            j -= 1;
            let mut aj = get!(j);
            while less(&p, &aj) {
                if j <= l {
                    return Err(InvalidOrder);
                }
                j -= 1;
                aj = get!(j);
            }
            if j < i {
                break;
            }
            set!(i, aj);
            set!(j, ai);
        }
        let (pv, ii) = (get!(u - 1), get!(i));
        set!(u - 1, ii);
        set!(i, pv);
        // the smaller half by recursion, the larger one by the loop
        let (rl, ru);
        if i - l < u - i {
            rl = l;
            ru = i - 1;
            l = i + 1;
        } else {
            rl = i + 1;
            ru = u;
            u = i - 1;
        }
        auxsort(v, rl, ru, less)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts() {
        let mut v = vec![5.0, 1.0, 4.0, 2.0, 3.0, 9.0, 0.0, 7.0, 8.0, 6.0];
        sort_f64(&mut v).unwrap();
        assert_eq!(v, (0..10).map(f64::from).collect::<Vec<_>>());
    }

    #[test]
    fn ties_keep_luajits_order() {
        // (key, original position): sorted by key only
        let mut v: Vec<(u32, u32)> = [3, 1, 3, 2, 1, 3, 2, 1].iter().enumerate().map(|(i, &k)| (k, i as u32)).collect();
        sort_by(&mut v, |a, b| a.0 < b.0).unwrap();
        let keys: Vec<u32> = v.iter().map(|p| p.0).collect();
        assert_eq!(keys, vec![1, 1, 1, 2, 2, 3, 3, 3]);
    }

    #[test]
    fn sorts_every_length() {
        let mut seed = 1u64;
        for n in 0..200 {
            let mut v: Vec<u32> = (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 33) as u32 % 7
                })
                .collect();
            sort_by(&mut v, |a, b| a < b).unwrap();
            assert!(v.windows(2).all(|w| w[0] <= w[1]));
        }
    }

    #[test]
    fn inconsistent_order_is_an_error() {
        let mut v: Vec<u32> = (0..50).collect();
        assert_eq!(sort_by(&mut v, |_, _| true), Err(InvalidOrder));
    }
}

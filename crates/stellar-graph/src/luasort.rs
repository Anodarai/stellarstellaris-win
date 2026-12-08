//! `table.sort` exactly as LuaJIT 2.1 does it (`lib_table.c`, `auxsort`: Lua 5.1's quicksort with
//! the median of three, no randomization), so that a list of equal keys ends up in the same order
//! as in the Lua. The graph's pull sorts short lists by level with it, and the order of nodes of
//! one level decides the order in which their deltas reach a shared dependent (floating-point
//! addition is not associative).

/// Sorts `a` (any length) with `less`, element for element as LuaJIT's `table.sort(a, less)`.
/// Panics on an inconsistent comparator ("invalid order function for sorting"), as Lua errors.
pub fn sort_by<T: Copy>(a: &mut [T], less: &mut impl FnMut(T, T) -> bool) {
    let n = a.len();
    if n > 1 {
        auxsort(a, 1, n, less);
    }
}

// 1-based indices, as the C code
#[inline]
fn at<T: Copy>(a: &[T], i: usize) -> T {
    a[i - 1]
}

#[inline]
fn swap<T: Copy>(a: &mut [T], i: usize, j: usize) {
    a.swap(i - 1, j - 1);
}

fn auxsort<T: Copy>(a: &mut [T], mut l: usize, mut u: usize, less: &mut impl FnMut(T, T) -> bool) {
    while l < u {
        // sort a[l], a[(l+u)/2] and a[u]
        if less(at(a, u), at(a, l)) {
            swap(a, l, u);
        }
        if u - l == 1 {
            break;
        }
        let mut i = (l + u) / 2;
        if less(at(a, i), at(a, l)) {
            swap(a, i, l);
        } else if less(at(a, u), at(a, i)) {
            swap(a, i, u);
        }
        if u - l == 2 {
            break;
        }
        let p = at(a, i); // the pivot
        swap(a, i, u - 1);
        // a[l] <= P == a[u-1] <= a[u]: sort from l+1 to u-2
        i = l;
        let mut j = u - 1;
        loop {
            loop {
                i += 1;
                if !less(at(a, i), p) {
                    break;
                }
                if i >= u {
                    panic!("invalid order function for sorting");
                }
            }
            loop {
                j -= 1;
                if !less(p, at(a, j)) {
                    break;
                }
                if j <= l {
                    panic!("invalid order function for sorting");
                }
            }
            if j < i {
                break;
            }
            swap(a, i, j);
        }
        swap(a, u - 1, i);
        // the smaller half recursively, the larger one by the loop
        let (lo, hi);
        if i - l < u - i {
            lo = l;
            hi = i - 1;
            l = i + 1;
        } else {
            lo = i + 1;
            hi = u;
            u = i - 1;
        }
        auxsort(a, lo, hi, less);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts() {
        let mut seed = 1u64;
        for n in 0..200 {
            let mut v: Vec<u32> = (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 33) as u32 % 7
                })
                .collect();
            sort_by(&mut v, &mut |a, b| a < b);
            assert!(v.windows(2).all(|w| w[0] <= w[1]));
        }
    }
}

//! Version numbers, and the "which profile does this version read with" rule the lexer, the reader
//! and the math share.

use std::cmp::Ordering;

fn parts(v: &str) -> Vec<f64> {
    v.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap_or(f64::MAX))
        .collect()
}

/// `compare_versions(a, b)`: by numbers (`"3.12.5" > "3.9.1"`), a missing number is 0.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let p = x.get(i).copied().unwrap_or(0.0);
        let q = y.get(i).copied().unwrap_or(0.0);
        if p != q {
            return if p < q { Ordering::Less } else { Ordering::Greater };
        }
    }
    Ordering::Equal
}

/// the versions measured; between two ranges a profile is the earlier one's, marked uncertain
pub(crate) const MEASURED: [(&str, &str); 3] =
    [("1.0.0", "1.2.5"), ("2.3.0", "2.5.0"), ("3.12.5", "4.5.2")];

/// The index of the last profile at or before `version` (the first profile if none is), or of the
/// latest one without a version.
pub(crate) fn chosen(profiles: &[&str], version: Option<&str>) -> usize {
    match version {
        None => profiles.len() - 1,
        Some(v) => {
            let mut at = 0;
            for (i, p) in profiles.iter().enumerate() {
                if compare_versions(p, v) != Ordering::Greater {
                    at = i;
                }
            }
            at
        }
    }
}

/// Whether the version was not measured and a profile changes in the gap it is in.
pub(crate) fn uncertain(profiles: &[&str], version: &str) -> bool {
    use Ordering::{Greater, Less};
    let le = |a: &str, b: &str| compare_versions(a, b) != Greater;
    if MEASURED.iter().any(|(a, b)| le(a, version) && le(version, b)) {
        return false;
    }
    let (mut before, mut after) = (None, None);
    for (a, b) in MEASURED {
        if compare_versions(b, version) == Less {
            before = Some(b);
        }
        if after.is_none() && compare_versions(a, version) == Greater {
            after = Some(a);
        }
    }
    profiles.iter().any(|p| {
        before.is_none_or(|b| compare_versions(p, b) == Greater) && after.is_none_or(|a| le(p, a))
    })
}

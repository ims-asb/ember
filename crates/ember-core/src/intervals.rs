//! Wall-clock intervals `(start, end)` in unix seconds, half-open: `end` is not
//! included. Used to count the same real time only once, however many
//! receipts or project names it was claimed under.

/// Sort, drop empty ones and join those that overlap or touch.
pub fn merge(mut v: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    v.retain(|(s, e)| e > s);
    v.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::with_capacity(v.len());
    for (s, e) in v {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// Seconds covered. `v` must be merged.
pub fn total(v: &[(i64, i64)]) -> i64 {
    v.iter()
        .fold(0i64, |acc, (s, e)| acc.saturating_add(e.saturating_sub(*s)))
}

/// What is in `a` but not in `b`. Both must be merged.
pub fn subtract(a: &[(i64, i64)], b: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for &(mut s, e) in a {
        for &(bs, be) in b {
            if be <= s || bs >= e {
                continue;
            }
            if bs > s {
                out.push((s, bs));
            }
            s = s.max(be);
            if s >= e {
                break;
            }
        }
        if s < e {
            out.push((s, e));
        }
    }
    out
}

/// Seconds that are in both. Both must be merged.
pub fn overlap(a: &[(i64, i64)], b: &[(i64, i64)]) -> i64 {
    total(a) - total(&subtract(a, b))
}

/// Keep the earliest `secs` seconds.
pub fn trim_to(v: &[(i64, i64)], secs: i64) -> Vec<(i64, i64)> {
    let mut left = secs.max(0);
    let mut out = Vec::new();
    for &(s, e) in v {
        if left == 0 {
            break;
        }
        let take = (e - s).min(left);
        out.push((s, s + take));
        left -= take;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_joins_overlapping_and_touching() {
        assert_eq!(
            merge(vec![(10, 20), (0, 5), (5, 8), (15, 30), (40, 40), (50, 45)]),
            vec![(0, 8), (10, 30)]
        );
        assert!(merge(vec![]).is_empty());
    }

    #[test]
    fn totals_and_overlap() {
        let a = vec![(0, 100), (200, 300)];
        let b = vec![(50, 250)];
        assert_eq!(total(&a), 200);
        assert_eq!(overlap(&a, &b), 100);
        assert_eq!(overlap(&b, &a), 100);
        assert_eq!(overlap(&a, &[]), 0);
    }

    #[test]
    fn subtract_leaves_the_remainder() {
        let a = vec![(0, 100), (200, 300)];
        assert_eq!(subtract(&a, &[(50, 250)]), vec![(0, 50), (250, 300)]);
        assert_eq!(subtract(&a, &[(0, 1000)]), vec![]);
        assert_eq!(subtract(&a, &[]), a);
        assert_eq!(
            subtract(&[(0, 100)], &[(10, 20), (30, 40)]),
            vec![(0, 10), (20, 30), (40, 100)]
        );
    }

    #[test]
    fn trim_keeps_the_earliest_seconds() {
        let a = vec![(0, 100), (200, 300)];
        assert_eq!(trim_to(&a, 150), vec![(0, 100), (200, 250)]);
        assert_eq!(trim_to(&a, 1000), a);
        assert!(trim_to(&a, 0).is_empty());
    }
}

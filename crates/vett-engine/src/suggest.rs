//! "Did you mean" suggestions, shared by every crate that reports unknown names.

/// Edit distance over bytes where swapping two neighbours counts as one edit (optimal string
/// alignment), so `exce` is one edit from `exec`. Only used on error paths.
pub fn edit_distance(left: &str, right: &str) -> usize {
    let (l, r) = (left.as_bytes(), right.as_bytes());
    let width = r.len() + 1;
    // One flat table, (l.len() + 1) rows of `width`.
    let mut table = vec![0usize; (l.len() + 1) * width];
    for (row, line) in table.chunks_mut(width).enumerate() {
        line[0] = row;
    }
    for (col, cell) in table.iter_mut().take(width).enumerate() {
        *cell = col;
    }
    for row in 1..=l.len() {
        for col in 1..=r.len() {
            let cost = usize::from(l[row - 1] != r[col - 1]);
            let mut best = (table[(row - 1) * width + col] + 1)
                .min(table[row * width + col - 1] + 1)
                .min(table[(row - 1) * width + col - 1] + cost);
            let swapped =
                row > 1 && col > 1 && l[row - 1] == r[col - 2] && l[row - 2] == r[col - 1];
            if swapped {
                best = best.min(table[(row - 2) * width + col - 2] + 1);
            }
            table[row * width + col] = best;
        }
    }
    table[l.len() * width + r.len()]
}

/// The closest candidate, within a distance that grows with the name (1 to 3 edits).
pub fn suggest<'a, I>(name: &str, candidates: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    let max = (name.len() / 3).clamp(1, 3);
    candidates
        .into_iter()
        .map(|c| (c, edit_distance(name, c)))
        .filter(|(_, d)| *d <= max)
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

/// `" (did you mean `x`?)"`, or nothing.
pub fn hint(s: Option<&str>) -> String {
    s.map(|s| format!(" (did you mean `{s}`?)"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn suggests_within_scaled_distance() {
        assert_eq!(suggest("exce", ["exec", "ui"]), Some("exec"));
        assert_eq!(suggest("ab", ["xy"]), None);
        assert_eq!(suggest("pr.lsit", ["pr.list", "pr.get"]), Some("pr.list"));
        assert_eq!(hint(Some("a")), " (did you mean `a`?)");
        assert_eq!(hint(None), "");
        assert_eq!(edit_distance("exce", "exec"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }

    proptest! {
        #[test]
        fn edit_distance_is_a_metric(a in "[a-z_.]{0,12}", b in "[a-z_.]{0,12}") {
            prop_assert_eq!(edit_distance(&a, &b), edit_distance(&b, &a));
            prop_assert_eq!(edit_distance(&a, &a), 0);
            prop_assert!(edit_distance(&a, &b) <= a.len().max(b.len()));
        }
    }
}

//! Which open pull requests build on which, from their branch names.

use std::collections::{BTreeMap, HashMap};

/// What a pull request says about its place, all of one repository.
#[derive(Debug, Clone)]
pub(crate) struct Link<'a> {
    pub number: u64,
    pub head: &'a str,
    pub base: &'a str,
}

/// A pull request of a stack. Places come in the order they are shown: a pull request, then
/// each branch of the stack above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    /// Its index in the links.
    pub at: usize,
    /// The ones below it, bottom first, as indexes in the links.
    pub below: Vec<usize>,
    /// How many build directly on it.
    pub on_top: usize,
    /// Its base branch leads back to itself.
    pub looped: bool,
    /// All open pull requests from its base branch, when there are several.
    pub same_head: Vec<u64>,
}

/// The stacks among `links`, lowest number first; what is in no stack is left out.
///
/// A fork's branch can have the name of one here, and the data does not say which pull
/// requests come from forks. Two kinds are certainly not a stack's lower part: one from a
/// branch with the name of its own base, and one from the `default` branch, on which nearly
/// every pull request would then sit.
pub(crate) fn places(links: &[Link<'_>], default: &str) -> Vec<Place> {
    let mut heads: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, l) in links.iter().enumerate() {
        if !l.head.is_empty() && l.head != l.base && l.head != default {
            heads.entry(l.head).or_default().push(i);
        }
    }
    let candidates = |i: usize| heads.get(links[i].base).map_or(&[][..], Vec::as_slice);
    // Of several, the newest: the one `pr.merge` takes.
    let mut parent: Vec<Option<usize>> = (0..links.len())
        .map(|i| {
            candidates(i)
                .iter()
                .copied()
                .max_by_key(|c| links[*c].number)
        })
        .collect();
    let looped = cut_loops(links, &mut parent);

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); links.len()];
    let mut roots = BTreeMap::new();
    for (i, p) in parent.iter().enumerate() {
        match p {
            Some(p) => children[*p].push(i),
            None => {
                roots.insert(links[i].number, i);
            }
        }
    }
    for c in &mut children {
        c.sort_by_key(|i| links[*i].number);
    }

    let mut out = Vec::new();
    for root in roots.into_values().filter(|r| !children[*r].is_empty()) {
        let mut todo = vec![(root, Vec::new())];
        while let Some((at, below)) = todo.pop() {
            let mut above = below.clone();
            above.push(at);
            // The last pushed comes first.
            todo.extend(children[at].iter().rev().map(|c| (*c, above.clone())));
            let same = candidates(at);
            out.push(Place {
                at,
                below,
                on_top: children[at].len(),
                looped: looped[at],
                same_head: if same.len() > 1 {
                    let mut all: Vec<u64> = same.iter().map(|i| links[*i].number).collect();
                    all.sort_unstable();
                    all
                } else {
                    Vec::new()
                },
            });
        }
    }
    out
}

/// Makes the lowest number of each circle of bases its bottom, and says which are in one.
fn cut_loops(links: &[Link<'_>], parent: &mut [Option<usize>]) -> Vec<bool> {
    let mut looped = vec![false; parent.len()];
    // The walk that first came by.
    let mut seen: Vec<Option<usize>> = vec![None; parent.len()];
    for start in 0..parent.len() {
        let mut at = Some(start);
        while let Some(i) = at.filter(|i| seen[*i].is_none()) {
            seen[i] = Some(start);
            at = parent[i];
        }
        let Some(first) = at.filter(|i| seen[*i] == Some(start)) else {
            continue;
        };
        let mut circle = vec![first];
        while let Some(next) = parent[circle[circle.len() - 1]].filter(|n| *n != first) {
            circle.push(next);
        }
        for i in &circle {
            looped[*i] = true;
        }
        if let Some(bottom) = circle.into_iter().min_by_key(|i| links[*i].number) {
            parent[bottom] = None;
        }
    }
    looped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(number, head, base)` to `(number, below, looped)`.
    fn shown(prs: &[(u64, &str, &str)]) -> Vec<(u64, Vec<u64>, bool)> {
        let links: Vec<Link<'_>> = prs
            .iter()
            .map(|&(number, head, base)| Link { number, head, base })
            .collect();
        places(&links, "main")
            .into_iter()
            .map(|p| {
                let below = p.below.iter().map(|i| links[*i].number).collect();
                (links[p.at].number, below, p.looped)
            })
            .collect()
    }

    #[test]
    fn branches_come_one_after_the_other_and_single_ones_not_at_all() {
        let prs = [
            (9, "e", "main"),
            (5, "d", "b"),
            (4, "c", "a"),
            (2, "b", "a"),
            (1, "a", "main"),
        ];
        assert_eq!(
            shown(&prs),
            [
                (1, vec![], false),
                (2, vec![1], false),
                (5, vec![1, 2], false),
                (4, vec![1], false),
            ]
        );
    }

    #[test]
    fn a_circle_ends_and_keeps_what_sits_on_it() {
        let prs = [
            (3, "c", "b"),
            (2, "b", "a"),
            (1, "a", "b"),
            (7, "x", "main"),
        ];
        assert_eq!(
            shown(&prs),
            [
                (1, vec![], true),
                (2, vec![1], true),
                (3, vec![1, 2], false)
            ]
        );
    }

    #[test]
    fn a_fork_s_main_is_not_below_everything() {
        let prs = [
            (1, "main", "main"),
            (2, "a", "main"),
            (3, "main", "dev"),
            (4, "dev", "dev"),
            (5, "b", "dev"),
        ];
        assert_eq!(shown(&prs), []);
    }

    #[test]
    fn of_two_from_one_branch_the_newest_is_below() {
        let links = [(1, "a", "main"), (3, "a", "dev"), (4, "b", "a")]
            .map(|(number, head, base)| Link { number, head, base });
        let got = places(&links, "main");
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].at, &got[1].below), (1, &vec![1]));
        assert_eq!(got[1].same_head, [1, 3]);
    }
}

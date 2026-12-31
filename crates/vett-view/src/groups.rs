//! Rows under headings: where the groups of a `group:` query start, for shells to draw.

use vett_protocol::Row;
use vett_query::Plan;

/// One group of the rows shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Its first row, an index into the rows.
    pub at: usize,
    pub name: String,
    /// How many rows it has, also those outside the window.
    pub count: usize,
}

impl Group {
    /// What its heading says.
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            "none"
        } else {
            &self.name
        }
    }
}

/// The groups of the rows shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Groups {
    /// What they are grouped by. The headings say it, so its column is not needed.
    pub key: String,
    /// In order, the first at row 0.
    pub list: Vec<Group>,
}

/// A line of a grouped table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupLine {
    /// The heading of a group, by its index.
    Heading(usize),
    Row(usize),
}

impl Groups {
    /// The groups of `rows`, in `plan`'s order. `None` unless it groups them and there are
    /// two at least: one heading over everything says nothing.
    pub fn of(plan: &Plan, rows: &[&Row]) -> Option<Self> {
        let key = plan.group()?;
        let mut list: Vec<Group> = Vec::new();
        for (at, row) in rows.iter().enumerate() {
            let name = vett_query::group_name(row, key);
            match list.last_mut() {
                Some(g) if g.name == name => g.count += 1,
                _ => list.push(Group { at, name, count: 1 }),
            }
        }
        (list.len() > 1).then(|| Self {
            key: key.to_owned(),
            list,
        })
    }

    fn starts(&self, row: usize) -> bool {
        self.list.binary_search_by_key(&row, |g| g.at).is_ok()
    }

    /// The first row to show so that `last` ends a window of `height` lines, headings
    /// included. A window starts with the heading of the group it is in.
    pub(crate) fn first_before(&self, last: usize, height: usize) -> usize {
        let (mut first, mut lines) = (last, 2);
        while first > 0 {
            lines += 1 + usize::from(self.starts(first));
            if lines > height {
                break;
            }
            first -= 1;
        }
        first
    }

    /// How many of the `len` rows from `first` on fit `height` lines; one at least.
    pub(crate) fn fitting(&self, first: usize, len: usize, height: usize) -> usize {
        let mut lines = 1;
        let fits = (first..len).take_while(|&r| {
            lines += 1 + usize::from(r > first && self.starts(r));
            lines <= height
        });
        fits.count().max(1).min(len.saturating_sub(first))
    }

    /// The groups of the `count` rows from `first` on, as indices into those.
    pub(crate) fn window(&self, first: usize, count: usize) -> Self {
        let from = self.list.partition_point(|g| g.at <= first).max(1) - 1;
        let list = self.list[from..]
            .iter()
            .take_while(|g| g.at < first + count);
        Self {
            key: self.key.clone(),
            list: list
                .map(|g| Group {
                    at: g.at.saturating_sub(first),
                    ..g.clone()
                })
                .collect(),
        }
    }

    /// What to draw for `rows` rows, top to bottom.
    pub fn lines(&self, rows: usize) -> Vec<GroupLine> {
        let mut next = self.list.iter().enumerate().peekable();
        let mut out = Vec::with_capacity(rows + self.list.len());
        for row in 0..rows {
            if let Some((i, _)) = next.next_if(|(_, g)| g.at == row) {
                out.push(GroupLine::Heading(i));
            }
            out.push(GroupLine::Row(row));
        }
        out
    }
}

/// `text` without its middle, as long as `fits` allows: `trusted…server`.
pub fn cut_middle(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (2..chars.len()).rev() {
        let (head, tail) = (keep.div_ceil(2), keep / 2);
        let cut: String = chars[..head]
            .iter()
            .chain(std::iter::once(&'…'))
            .chain(&chars[chars.len() - tail..])
            .collect();
        if fits(&cut) {
            return cut;
        }
    }
    "…".to_owned()
}

#[cfg(test)]
mod tests {
    use super::GroupLine::Heading;
    use super::*;

    fn groups(at: &[(usize, usize)]) -> Groups {
        Groups {
            key: "project".into(),
            list: at
                .iter()
                .map(|&(at, count)| Group {
                    at,
                    name: format!("g{at}"),
                    count,
                })
                .collect(),
        }
    }

    #[test]
    fn windows_count_the_headings() {
        // Rows 0 1 2 | 3 | 4 5.
        let g = groups(&[(0, 3), (3, 1), (4, 2)]);
        // Heading, 0, 1, 2, heading, 3.
        assert_eq!(g.fitting(0, 6, 6), 4);
        assert_eq!(g.fitting(0, 6, 5), 3, "a heading alone shows no row");
        assert_eq!(g.first_before(3, 6), 0);
        assert_eq!(g.first_before(5, 5), 3);
        assert_eq!(g.first_before(5, 3), 4);
        for height in 2..12 {
            for last in 0..6 {
                let first = g.first_before(last, height);
                let end = first + g.fitting(first, 6, height);
                assert!(
                    first <= last && last < end,
                    "{last} in {height}: {first}..{end}"
                );
            }
        }
        let w = g.window(1, 3);
        let at: Vec<(usize, &str)> = w.list.iter().map(|g| (g.at, g.name.as_str())).collect();
        assert_eq!(at, [(0, "g0"), (2, "g3")]);
        assert_eq!(
            w.lines(3),
            [
                Heading(0),
                GroupLine::Row(0),
                GroupLine::Row(1),
                Heading(1),
                GroupLine::Row(2)
            ]
        );
    }

    #[test]
    fn a_name_keeps_both_ends() {
        let cut = |n: usize| cut_middle("trusted-server", |s| s.chars().count() <= n);
        assert_eq!(cut(14), "trusted-server");
        assert_eq!(cut(9), "trus…rver");
        assert_eq!(cut(3), "t…r");
        assert_eq!(cut(1), "…");
    }
}

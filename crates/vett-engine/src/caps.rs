//! Capabilities: what a caller may reach. A primitive declares the caps it needs; a caller
//! holds a grant; a call runs only when the grant covers the need.

use std::fmt;

use bitflags::bitflags;

bitflags! {
    /// A set of capabilities. Plain `u64`: copied, never allocated.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
    pub struct Caps: u64 {
        /// Read pull requests, issues, milestones, boards from the forge.
        const FORGE_READ  = 1 << 0;
        /// Create or change forge objects (comments, labels, merges).
        const FORGE_WRITE = 1 << 1;
        /// Read repositories: branches, worktrees, status, diffs.
        const VCS_READ    = 1 << 2;
        /// Change repositories: create or remove worktrees and branches, commit.
        const VCS_WRITE   = 1 << 3;
        /// Read vett's own store: tasks, reviews, settings, events.
        const STORE_READ  = 1 << 4;
        /// Change vett's own store.
        const STORE_WRITE = 1 << 5;
        /// Read files inside focused projects.
        const FS_READ     = 1 << 6;
        /// Write files inside focused projects.
        const FS_WRITE    = 1 << 7;
        /// Start coding agents.
        const AGENT       = 1 << 8;
        /// Start builds.
        const BUILD       = 1 << 9;
        /// Run external programs through `vett.exec`.
        const EXEC        = 1 << 10;
        /// Start and call plugins.
        const PLUGIN      = 1 << 11;
        /// Show notifications, open views, copy to the clipboard.
        const UI          = 1 << 12;
    }
}

/// Every named capability, in a stable order. Manifests and `vett trust --allow` use these names.
pub const CAP_NAMES: &[(&str, Caps)] = &[
    ("forge_read", Caps::FORGE_READ),
    ("forge_write", Caps::FORGE_WRITE),
    ("vcs_read", Caps::VCS_READ),
    ("vcs_write", Caps::VCS_WRITE),
    ("store_read", Caps::STORE_READ),
    ("store_write", Caps::STORE_WRITE),
    ("fs_read", Caps::FS_READ),
    ("fs_write", Caps::FS_WRITE),
    ("agent", Caps::AGENT),
    ("build", Caps::BUILD),
    ("exec", Caps::EXEC),
    ("plugin", Caps::PLUGIN),
    ("ui", Caps::UI),
];

/// Group names accepted alongside single capabilities.
pub const CAP_GROUPS: &[(&str, Caps)] = &[
    (
        "read",
        Caps::FORGE_READ
            .union(Caps::VCS_READ)
            .union(Caps::STORE_READ)
            .union(Caps::FS_READ),
    ),
    (
        "write",
        Caps::FORGE_WRITE
            .union(Caps::VCS_WRITE)
            .union(Caps::STORE_WRITE)
            .union(Caps::FS_WRITE),
    ),
];

/// A capability name that is not known.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown capability `{name}`{}", suggestion.map(|s| format!(" (did you mean `{s}`?)")).unwrap_or_default())]
pub struct UnknownCap {
    pub name: String,
    pub suggestion: Option<&'static str>,
}

impl Caps {
    /// Parses one name (a capability or a group). Case-insensitive; `-` and `_` are the same.
    pub fn parse(name: &str) -> Result<Caps, UnknownCap> {
        let norm: String = name
            .trim()
            .chars()
            .map(|c| {
                if c == '-' {
                    '_'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect();
        if norm == "all" {
            return Ok(Caps::all());
        }
        CAP_NAMES
            .iter()
            .chain(CAP_GROUPS)
            .find(|(n, _)| *n == norm)
            .map(|(_, c)| *c)
            .ok_or_else(|| UnknownCap {
                suggestion: closest(&norm),
                name: name.to_owned(),
            })
    }

    /// Parses a list of names into one set.
    pub fn parse_all<I, S>(names: I) -> Result<Caps, UnknownCap>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        names
            .into_iter()
            .try_fold(Caps::empty(), |acc, n| Ok(acc | Caps::parse(n.as_ref())?))
    }

    /// The single-capability names in this set, in [`CAP_NAMES`] order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        CAP_NAMES
            .iter()
            .filter(move |(_, c)| self.contains(*c))
            .map(|(n, _)| *n)
    }
}

/// Serialized as a list of names (`["exec", "ui"]`): readable in manifests and on the wire.
impl serde::Serialize for Caps {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.names())
    }
}

impl<'de> serde::Deserialize<'de> for Caps {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let names = Vec::<String>::deserialize(d)?;
        Caps::parse_all(&names).map_err(serde::de::Error::custom)
    }
}

impl fmt::Display for Caps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        for (i, n) in self.names().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            f.write_str(n)?;
        }
        Ok(())
    }
}

/// The closest known name within edit distance 2.
fn closest(name: &str) -> Option<&'static str> {
    CAP_NAMES
        .iter()
        .chain(CAP_GROUPS)
        .map(|(n, _)| (*n, edit_distance(name, n)))
        .filter(|(_, d)| *d <= 2)
        .min_by_key(|(_, d)| *d)
        .map(|(n, _)| n)
}

/// Levenshtein distance over bytes. Only used on error paths (suggestions).
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn names_round_trip() {
        for (name, cap) in CAP_NAMES {
            assert_eq!(Caps::parse(name).unwrap(), *cap);
            assert_eq!(cap.names().collect::<Vec<_>>(), vec![*name]);
        }
    }

    #[test]
    fn every_bit_has_a_name() {
        let named = CAP_NAMES.iter().fold(Caps::empty(), |a, (_, c)| a | *c);
        assert_eq!(named, Caps::all());
    }

    #[test]
    fn names_are_unique_and_lowercase() {
        let mut seen = std::collections::HashSet::new();
        for (n, _) in CAP_NAMES.iter().chain(CAP_GROUPS) {
            assert!(seen.insert(*n), "duplicate {n}");
            assert!(n.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }

    #[test]
    fn parsing_is_forgiving_about_case_and_dashes() {
        assert_eq!(Caps::parse("Forge-Read").unwrap(), Caps::FORGE_READ);
        assert_eq!(Caps::parse(" exec ").unwrap(), Caps::EXEC);
        assert_eq!(Caps::parse("all").unwrap(), Caps::all());
    }

    #[test]
    fn groups_expand() {
        let read = Caps::parse("read").unwrap();
        assert!(read.contains(Caps::FORGE_READ | Caps::FS_READ));
        assert!(!read.intersects(Caps::FORGE_WRITE | Caps::EXEC));
    }

    #[test]
    fn unknown_names_suggest() {
        let e = Caps::parse("exce").unwrap_err();
        assert_eq!(e.suggestion, Some("exec"));
        assert_eq!(
            e.to_string(),
            "unknown capability `exce` (did you mean `exec`?)"
        );
        let e = Caps::parse("teleport").unwrap_err();
        assert_eq!(e.suggestion, None);
        assert_eq!(e.to_string(), "unknown capability `teleport`");
    }

    #[test]
    fn parse_all_unions_and_stops_at_first_error() {
        assert_eq!(
            Caps::parse_all(["exec", "ui"]).unwrap(),
            Caps::EXEC | Caps::UI
        );
        assert!(Caps::parse_all(["exec", "nope"]).is_err());
        assert_eq!(Caps::parse_all::<_, &str>([]).unwrap(), Caps::empty());
    }

    #[test]
    fn display_lists_names() {
        assert_eq!(Caps::empty().to_string(), "none");
        assert_eq!((Caps::EXEC | Caps::UI).to_string(), "exec,ui");
    }

    #[test]
    fn serde_is_a_list_of_names() {
        let c = Caps::EXEC | Caps::FORGE_READ;
        let v = serde_json::to_value(c).unwrap();
        assert_eq!(v, serde_json::json!(["forge_read", "exec"]));
        assert_eq!(serde_json::from_value::<Caps>(v).unwrap(), c);
        assert_eq!(
            serde_json::from_value::<Caps>(serde_json::json!(["read"])).unwrap(),
            Caps::parse("read").unwrap()
        );
        assert!(
            serde_json::from_value::<Caps>(serde_json::json!(["exce"]))
                .unwrap_err()
                .to_string()
                .contains("did you mean")
        );
    }

    proptest! {
        #[test]
        fn display_parses_back(bits in any::<u64>()) {
            let caps = Caps::from_bits_truncate(bits);
            let text = caps.to_string();
            let back = if caps.is_empty() { Caps::empty() } else {
                Caps::parse_all(text.split(',')).unwrap()
            };
            prop_assert_eq!(back, caps);
        }

        #[test]
        fn edit_distance_is_a_metric(a in "[a-z_]{0,12}", b in "[a-z_]{0,12}") {
            prop_assert_eq!(edit_distance(&a, &b), edit_distance(&b, &a));
            prop_assert_eq!(edit_distance(&a, &a), 0);
            prop_assert!(edit_distance(&a, &b) <= a.len().max(b.len()));
        }
    }
}

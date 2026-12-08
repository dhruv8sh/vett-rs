//! Versioned (semver) milestones: titles like `v1.2.3`, and the next version after them.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A milestone version, `vMAJOR.MINOR.PATCH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// The version after this one: a major bump resets minor and patch, a minor bump resets
    /// patch.
    #[must_use]
    pub fn bump(self, bump: Bump) -> Self {
        match bump {
            Bump::Major => Self {
                major: self.major + 1,
                minor: 0,
                patch: 0,
            },
            Bump::Minor => Self {
                minor: self.minor + 1,
                patch: 0,
                ..self
            },
            Bump::Patch => Self {
                patch: self.patch + 1,
                ..self
            },
        }
    }

    /// The next version after the latest of `titles` (titles that are not versions are
    /// ignored); from `v0.0.0` when none is.
    pub fn next_after<'a>(titles: impl IntoIterator<Item = &'a str>, bump: Bump) -> Self {
        titles
            .into_iter()
            .filter_map(|t| t.parse::<Version>().ok())
            .max()
            .unwrap_or(Version {
                major: 0,
                minor: 0,
                patch: 0,
            })
            .bump(bump)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a version: use vMAJOR.MINOR.PATCH, like v1.2.0")]
pub struct ParseVersionError(pub String);

impl FromStr for Version {
    type Err = ParseVersionError;

    /// `v1.2.3` or `1.2.3`: three decimal numbers without leading zeros (`0` itself is
    /// fine), nothing else.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseVersionError(s.to_string());
        let rest = s.strip_prefix('v').unwrap_or(s);
        let parts: Vec<&str> = rest.split('.').collect();
        let [major, minor, patch] = parts.as_slice() else {
            return Err(err());
        };
        let num = |p: &str| -> Result<u64, ParseVersionError> {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if !digits || (p.len() > 1 && p.starts_with('0')) {
                return Err(err());
            }
            p.parse().map_err(|_| err())
        };
        Ok(Self {
            major: num(major)?,
            minor: num(minor)?,
            patch: num(patch)?,
        })
    }
}

/// Which part of a version `next` raises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Bump {
    Major,
    #[default]
    Minor,
    Patch,
}

impl Bump {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Major => "major",
            Self::Minor => "minor",
            Self::Patch => "patch",
        }
    }
}

/// Whether labels mark an item as high priority (`P0` or `P1`, ignoring case).
pub fn is_high_priority<S: AsRef<str>>(labels: &[S]) -> bool {
    labels
        .iter()
        .any(|l| matches!(l.as_ref().to_ascii_uppercase().as_str(), "P0" | "P1"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    #[test]
    fn versions_parse_with_or_without_v() {
        assert_eq!(
            v("v1.2.3"),
            Version {
                major: 1,
                minor: 2,
                patch: 3
            }
        );
        assert_eq!(v("0.10.0"), v("v0.10.0"));
        assert_eq!(v("1.2.3").to_string(), "v1.2.3");
    }

    #[test]
    fn non_versions_are_rejected() {
        for bad in [
            "",
            "v",
            "v1",
            "v1.2",
            "v1.2.3.4",
            "v1.2.x",
            "V1.2.3",
            "v01.2.3",
            "v1.2.3-rc1",
            "v1..3",
            " v1.2.3",
            "next",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn versions_order_numerically() {
        assert!(v("v0.10.0") > v("v0.9.9"));
        assert!(v("v1.0.0") > v("v0.99.0"));
    }

    #[test]
    fn bumps_reset_the_lower_parts() {
        assert_eq!(v("v1.2.3").bump(Bump::Major), v("v2.0.0"));
        assert_eq!(v("v1.2.3").bump(Bump::Minor), v("v1.3.0"));
        assert_eq!(v("v1.2.3").bump(Bump::Patch), v("v1.2.4"));
    }

    #[test]
    fn next_follows_the_latest_version_and_ignores_other_titles() {
        let titles = ["v0.4.0", "v0.10.0", "someday", "v0.9.1", "v1.0"];
        assert_eq!(Version::next_after(titles, Bump::Minor), v("v0.11.0"));
        assert_eq!(Version::next_after(titles, Bump::Patch), v("v0.10.1"));
        assert_eq!(Version::next_after(titles, Bump::Major), v("v1.0.0"));
        assert_eq!(Version::next_after(["backlog"], Bump::Minor), v("v0.1.0"));
    }

    #[test]
    fn p0_and_p1_are_high_priority() {
        assert!(is_high_priority(&["bug", "P1"]));
        assert!(is_high_priority(&["p0"]));
        assert!(!is_high_priority(&["P2", "P10"]));
        assert!(!is_high_priority::<&str>(&[]));
    }
}

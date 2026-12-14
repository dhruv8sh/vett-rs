//! New vett releases: which release tag is the newest one worth announcing, and the settings
//! and remembered state that govern checking and updating. Pure: the tags come from the
//! `ReleaseSource` port, [`crate::services::update`] checks and announces.

use std::fmt;

use semver::Version;
use serde::{Deserialize, Serialize};

/// The repository vett is released from (`vX.Y.Z` tags, a GitHub release per tag).
pub const RELEASE_REPO: &str = "dhruv8sh/vett-rs";

/// Whether the daemon checks for new releases at all.
pub const CHECK_KEY: &str = "updates.check";
/// What a new release leads to: [`AutoMode`].
pub const AUTO_KEY: &str = "updates.auto";
/// The modes of [`AUTO_KEY`], as the setting stores them.
pub const AUTO_MODES: &[&str] = &["off", "notify", "install"];
/// Hours between checks.
pub const CHECK_HOURS_KEY: &str = "updates.check_hours";
/// Whether pre-releases (`v1.2.0-rc.1`) count.
pub const PRERELEASES_KEY: &str = "updates.prereleases";
/// Toggle of the `vett.update_available` and `vett.updated` notifications.
pub const NOTIFY_KEY: &str = "notifications.update";

/// The newest release seen by the last check ([`Available`]), absent when none is newer.
pub const LATEST_STATE: &str = "update.latest";
/// When the last check ran (RFC 3339).
pub const CHECKED_AT_STATE: &str = "update.checked_at";
/// The release version already announced, so each release notifies once.
pub const ANNOUNCED_STATE: &str = "update.announced";
/// The release version an automatic install was last started for, so a failing one is not
/// retried at every check.
pub const AUTO_TRIED_STATE: &str = "update.auto_tried";
/// Most automatic installs of one release: a tag is pushed before its release files are
/// uploaded, so an early try can fail and a later one work.
pub const AUTO_ATTEMPTS: u64 = 4;
/// Least time between automatic installs of one release, in seconds.
pub const AUTO_RETRY_SECS: i64 = 30 * 60;

/// What a new release leads to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMode {
    /// Nothing but the hint in `vett status` and the TUI.
    Off,
    /// A notification as well.
    #[default]
    Notify,
    /// Installed without asking at the next idle moment, with a notification afterwards.
    Install,
}

impl AutoMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Notify => "notify",
            Self::Install => "install",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Off, Self::Notify, Self::Install]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

impl fmt::Display for AutoMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A newer release than the running vett.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    /// The running version, e.g. `0.4.0`.
    pub current: String,
    /// The newest release's version, e.g. `0.4.1`.
    pub latest: String,
    /// Its tag, e.g. `v0.4.1`.
    pub tag: String,
    /// Its release notes.
    pub notes_url: String,
}

/// The version a release tag names: `v1.2.3` or `1.2.3`, a pre-release like `v1.3.0-rc.1`
/// included. `None` for anything else.
pub fn parse_tag(tag: &str) -> Option<Version> {
    let t = tag.trim();
    let t = t.strip_prefix('v').unwrap_or(t);
    Version::parse(t).ok().filter(|v| v.build.is_empty())
}

/// The newest of `tags`, skipping pre-releases unless `prereleases`; with its tag.
pub fn newest<'a>(
    tags: impl IntoIterator<Item = &'a str>,
    prereleases: bool,
) -> Option<(Version, &'a str)> {
    tags.into_iter()
        .filter_map(|t| parse_tag(t).map(|v| (v, t)))
        .filter(|(v, _)| prereleases || v.pre.is_empty())
        .max_by(|a, b| a.0.cmp(&b.0))
}

/// The release notes of `tag`.
pub fn notes_url(tag: &str) -> String {
    format!("https://github.com/{RELEASE_REPO}/releases/tag/{tag}")
}

/// The newest release of `tags` newer than `current`, if any.
pub fn available<'a>(
    current: &Version,
    tags: impl IntoIterator<Item = &'a str>,
    prereleases: bool,
) -> Option<Available> {
    let (latest, tag) = newest(tags, prereleases)?;
    (latest > *current).then(|| Available {
        current: current.to_string(),
        latest: latest.to_string(),
        tag: tag.to_string(),
        notes_url: notes_url(tag),
    })
}

/// Whether a check is due: never checked, or `hours` passed since `last`.
pub fn due(last: Option<crate::Timestamp>, now: crate::Timestamp, hours: u64) -> bool {
    let Some(last) = last else {
        return true;
    };
    let secs = i64::try_from(hours.saturating_mul(3600)).unwrap_or(i64::MAX);
    now.duration_since(last).as_secs() >= secs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn tags_parse_with_or_without_v_and_reject_the_rest() {
        assert_eq!(parse_tag("v1.2.3"), Some(v("1.2.3")));
        assert_eq!(parse_tag("1.2.3"), Some(v("1.2.3")));
        assert_eq!(parse_tag("v1.3.0-rc.1"), Some(v("1.3.0-rc.1")));
        assert_eq!(parse_tag("v1.2"), None);
        assert_eq!(parse_tag("latest"), None);
        assert_eq!(parse_tag("v1.2.3+build"), None);
    }

    #[test]
    fn the_newest_release_skips_prereleases_unless_asked() {
        let tags = ["v0.3.9", "v0.4.0", "v0.10.0-rc.1", "nightly", "v0.9.1"];
        assert_eq!(newest(tags, false).map(|(_, t)| t), Some("v0.9.1"));
        assert_eq!(newest(tags, true).map(|(_, t)| t), Some("v0.10.0-rc.1"));
        assert_eq!(newest(["junk"], false), None);
    }

    #[test]
    fn only_a_newer_release_is_available() {
        let tags = ["v0.4.0", "v0.4.1"];
        let a = available(&v("0.4.0"), tags, false).unwrap();
        assert_eq!(a.latest, "0.4.1");
        assert_eq!(a.tag, "v0.4.1");
        assert_eq!(
            a.notes_url,
            "https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1"
        );
        assert_eq!(available(&v("0.4.1"), tags, false), None);
        // Never a downgrade.
        assert_eq!(available(&v("0.5.0"), tags, false), None);
        // A pre-release of the running version is older than it.
        assert_eq!(available(&v("0.5.0"), ["v0.5.0-rc.1"], true), None);
    }

    #[test]
    fn checks_are_due_after_the_interval() {
        let t0: crate::Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let later = |h: i64| t0 + jiff::SignedDuration::from_hours(h);
        assert!(due(None, t0, 24));
        assert!(!due(Some(t0), later(23), 24));
        assert!(due(Some(t0), later(24), 24));
    }

    #[test]
    fn auto_modes_round_trip() {
        for m in AUTO_MODES {
            assert_eq!(AutoMode::parse(m).unwrap().as_str(), *m);
        }
        assert_eq!(AutoMode::parse("sometimes"), None);
    }
}

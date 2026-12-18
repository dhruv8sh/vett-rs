//! Build provenance embedded at compile time and channel classification (`release` vs
//! `prerelease` vs `main` vs `beta`).

use serde::Serialize;
use vett_api::VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Built from an exact release tag (e.g. `v0.4.0`) or installed as a packaged release.
    Release,
    /// Built from a pre-release tag (e.g. `v0.5.0-rc.1`).
    Prerelease,
    /// Clean build from the `main` branch with no release tag.
    Main,
    /// Built from any non-`main` branch, detached non-tagged commit, or dirty working tree.
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Prerelease => "prerelease",
            Self::Main => "main",
            Self::Beta => "beta",
        }
    }

    pub fn is_released(self) -> bool {
        matches!(self, Self::Release | Self::Prerelease)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BuildInfo {
    pub version: String,
    pub channel: Channel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    pub dirty: bool,
}

impl BuildInfo {
    pub fn current() -> Self {
        let non_empty = |s: &'static str| (!s.is_empty()).then(|| s.to_string());
        let tag = non_empty(env!("VETT_BUILD_TAG"));
        let branch = non_empty(env!("VETT_BUILD_BRANCH"));
        let sha = non_empty(env!("VETT_BUILD_SHA"));
        let dirty = env!("VETT_BUILD_DIRTY") == "1";
        Self::from_parts(VERSION, tag, branch, sha, dirty)
    }

    pub fn from_parts(
        version: &str,
        tag: Option<String>,
        branch: Option<String>,
        sha: Option<String>,
        dirty: bool,
    ) -> Self {
        let channel = classify(
            version,
            tag.as_deref(),
            branch.as_deref(),
            sha.as_deref(),
            dirty,
        );
        Self {
            version: version.to_string(),
            channel,
            tag,
            branch,
            sha,
            dirty,
        }
    }

    pub fn summary(&self) -> String {
        let mut details = vec![self.channel.as_str().to_string()];
        if let Some(tag) = &self.tag {
            details.push(format!("tag {tag}"));
        } else if let Some(branch) = &self.branch {
            details.push(format!("branch {branch}"));
        }
        if let Some(sha) = &self.sha {
            details.push(sha.clone());
        }
        if self.dirty {
            details.push("dirty".to_string());
        }
        format!("{} ({})", self.version, details.join(", "))
    }
}

/// Determines the build channel from compile-time provenance.
pub fn classify(
    version: &str,
    tag: Option<&str>,
    branch: Option<&str>,
    sha: Option<&str>,
    dirty: bool,
) -> Channel {
    if dirty {
        return Channel::Beta;
    }
    if let Some(tag) = tag {
        let bare = tag.trim_start_matches('v');
        if let Ok(parsed) = semver::Version::parse(bare) {
            return if parsed.pre.is_empty() {
                Channel::Release
            } else {
                Channel::Prerelease
            };
        }
        // Non-semver tag still counts as a branch/non-release build.
        return Channel::Beta;
    }
    match branch {
        Some("main") => Channel::Main,
        Some(_) => Channel::Beta,
        None if sha.is_some() => Channel::Beta,
        // Source tarball / package built without `.git` and without CI tag metadata.
        None => match semver::Version::parse(version) {
            Ok(v) if !v.pre.is_empty() => Channel::Prerelease,
            _ => Channel::Release,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_release_tag_is_release() {
        assert_eq!(
            classify("0.4.0", Some("v0.4.0"), None, Some("abc123"), false),
            Channel::Release
        );
        assert_eq!(
            classify(
                "0.5.0-rc.1",
                Some("v0.5.0-rc.1"),
                None,
                Some("abc123"),
                false
            ),
            Channel::Prerelease
        );
    }

    #[test]
    fn clean_main_branch_without_tag_is_main() {
        assert_eq!(
            classify("0.4.0", None, Some("main"), Some("abc123"), false),
            Channel::Main
        );
    }

    #[test]
    fn feature_branch_or_detached_pr_or_dirty_is_beta() {
        assert_eq!(
            classify("0.4.0", None, Some("feat/doctor"), Some("abc123"), false),
            Channel::Beta
        );
        // Detached PR commit in CI (`bins.yml`) has a SHA but neither branch nor release tag.
        assert_eq!(
            classify("0.4.0", None, None, Some("abc123"), false),
            Channel::Beta
        );
        // Dirty checkout is always beta even on `main` or at a tag.
        assert_eq!(
            classify("0.4.0", Some("v0.4.0"), Some("main"), Some("abc123"), true),
            Channel::Beta
        );
        assert_eq!(
            classify("0.4.0", None, Some("main"), Some("abc123"), true),
            Channel::Beta
        );
    }

    #[test]
    fn packaged_tarball_without_git_falls_back_to_version() {
        assert_eq!(classify("0.4.0", None, None, None, false), Channel::Release);
        assert_eq!(
            classify("0.4.0-rc.1", None, None, None, false),
            Channel::Prerelease
        );
    }
}
